// SPDX-License-Identifier: AGPL-3.0-or-later
//! Optional `model.toml` manifest inside a model directory.
//!
//! Auto-detection makes this unnecessary for standard exports; it exists for
//! custom layouts, ambiguous folders, and friendlier names. Every field is
//! optional and validated; unknown keys are rejected (typo protection).

use std::path::Path;

use serde::Deserialize;

use avoxado_core::ModelKind;

use crate::{Error, Result};

/// Sparse manifest declaring what a model folder is.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Display name; defaults to the folder name.
    pub name: Option<String>,
    /// Model kind; must match the registry's kind vocabulary.
    pub kind: Option<String>,
    /// BCP-47 language hint, or `multi`.
    pub language: Option<String>,
    /// Backend-specific passthrough options (kept opaque; consumed by the
    /// engine crates).
    pub options: Option<toml::Value>,
}

impl Manifest {
    /// Parse `model.toml` in `dir`; absent file = `Ok(None)`.
    pub fn load(dir: &Path) -> Result<Option<Self>> {
        let path = dir.join("model.toml");
        let raw = match std::fs::read_to_string(&path) {
            Ok(raw) => raw,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(source.into()),
        };
        toml::from_str(&raw)
            .map(Some)
            .map_err(|source| Error::ManifestParse {
                path,
                source: Box::new(source),
            })
    }

    /// Map the declared kind string onto the registry vocabulary.
    pub fn kind(&self, manifest_path: &Path) -> Result<Option<ModelKind>> {
        let Some(kind) = self.kind.as_deref() else {
            return Ok(None);
        };
        match kind {
            "streaming-zipformer" => Ok(Some(ModelKind::StreamingZipformer)),
            "offline-transducer" => Ok(Some(ModelKind::OfflineTransducer)),
            "sense-voice" => Ok(Some(ModelKind::SenseVoice)),
            "whisper-onnx" => Ok(Some(ModelKind::WhisperOnnx)),
            "whisper-cpp" => Ok(Some(ModelKind::WhisperCpp)),
            "vad" => Ok(Some(ModelKind::Vad)),
            "moonshine-onnx" => Ok(Some(ModelKind::MoonshineOnnx)),
            other => Err(Error::UnknownKind {
                path: manifest_path.to_path_buf(),
                kind: other.to_owned(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn kind_strings_map_to_model_kinds() {
        let manifest_path = std::path::PathBuf::from("/m/model.toml");
        for (kind, expected) in [
            ("streaming-zipformer", ModelKind::StreamingZipformer),
            ("offline-transducer", ModelKind::OfflineTransducer),
            ("sense-voice", ModelKind::SenseVoice),
            ("whisper-onnx", ModelKind::WhisperOnnx),
            ("whisper-cpp", ModelKind::WhisperCpp),
            ("vad", ModelKind::Vad),
            ("moonshine-onnx", ModelKind::MoonshineOnnx),
        ] {
            let manifest: Manifest = toml::from_str(&format!("kind = \"{kind}\"")).unwrap();
            assert_eq!(manifest.kind(&manifest_path).unwrap(), Some(expected));
        }
    }

    #[test]
    fn unknown_kind_is_a_named_error() {
        let manifest: Manifest = toml::from_str("kind = \"ggml\"").unwrap();
        let err = manifest.kind(Path::new("/m/model.toml")).unwrap_err();
        assert!(err.to_string().contains("unknown kind `ggml`"));
    }

    #[test]
    fn sparse_manifest_is_valid() {
        let manifest: Manifest = toml::from_str("language = \"de\"").unwrap();
        assert_eq!(manifest.name, None);
        assert_eq!(manifest.language.as_deref(), Some("de"));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let result: std::result::Result<Manifest, _> = toml::from_str("kindd = \"whisper-cpp\"");
        assert!(result.is_err());
    }
}
