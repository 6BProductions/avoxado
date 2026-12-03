// SPDX-License-Identifier: AGPL-3.0-or-later
//! Streaming backend adapter: wraps the streaming Zipformer
//! [`StreamingTranscriber`] as a [`StreamingBackend`] whose `poll`
//! returns the LocalAgreement-2 stabilized draft (stable prefix +
//! tentative tail) and endpoint finals.
//!
//! The draft split is a pure function ([`split_hypothesis`]) so it is
//! testable without weights; the adapter only shuttles audio and text.

use avoxado_core::{Hypothesis, ModelInfo, StreamCaps, StreamingBackend, Transcriber, Transcript};
use avoxado_draft::{LocalAgreement, split_hypothesis};

use crate::StreamingTranscriber;

/// A streaming Zipformer served as a [`StreamingBackend`]. Owns the
/// recognizer — exactly one of this and the legacy
/// [`StreamingTranscriber`] slot is active per model.
pub struct ZipformerStream {
    info: ModelInfo,
    inner: StreamingTranscriber,
    /// Output of the last `accept_pcm` push, harvested by `poll`.
    pending: Transcript,
    agreement: LocalAgreement,
}

impl ZipformerStream {
    /// Bind the adapter around a loaded streaming transcriber.
    pub fn wrap(info: ModelInfo, inner: StreamingTranscriber) -> Self {
        Self {
            info,
            inner,
            pending: Transcript::default(),
            agreement: LocalAgreement::new(),
        }
    }
}

impl StreamingBackend for ZipformerStream {
    fn info(&self) -> &ModelInfo {
        &self.info
    }

    fn capabilities(&self) -> StreamCaps {
        StreamCaps {
            true_streaming: true,
            word_ts: false,
            languages: vec![self.info.language.clone()],
            sample_rate: 16_000,
        }
    }

    /// Feed the chunk to the chunked decoder. Decoding happens here
    /// (true streaming: the encoder state persists across chunks), and
    /// `poll` only harvests results.
    fn accept_pcm(&mut self, samples: &[f32]) {
        self.pending = self.inner.push(samples);
    }

    fn poll(&mut self) -> Hypothesis {
        let transcript = std::mem::take(&mut self.pending);
        let mut hypothesis = Hypothesis::default();
        if transcript.finals.is_empty() {
            let (stable, tentative) =
                split_hypothesis(transcript.partial.as_deref(), &mut self.agreement);
            hypothesis.stable = stable;
            hypothesis.tentative = tentative;
        } else {
            // The endpoint wiped the segment: forget its ghost.
            self.agreement.reset();
            hypothesis.finals = transcript.finals;
            hypothesis.is_final = true;
        }
        hypothesis
    }

    fn flush(&mut self) -> avoxado_core::Result<Option<String>> {
        self.inner
            .flush()
            .map(|transcript| transcript.map(|transcript| transcript.finals.join(" ")))
    }

    fn reset(&mut self) {
        self.inner.reset();
        self.agreement.reset();
    }

    /// True streaming decodes every chunk (cheap); the gate is a no-op.
    /// (Inherited default.) 
    fn set_decode_gate(&mut self, _open: bool) {}
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// First sighting: nothing agreed, everything tentative.
    #[test]
    fn first_partial_is_all_tentative() {
        let mut agreement = LocalAgreement::new();
        let (stable, tentative) = split_hypothesis(Some("hello wor"), &mut agreement);
        assert_eq!(stable, None);
        assert_eq!(tentative.as_deref(), Some("hello wor"));
    }

    /// Second sighting: the agreed prefix stabilizes, the rest stays
    /// tentative, and the split never duplicates or loses characters.
    #[test]
    fn agreement_splits_without_loss() {
        let mut agreement = LocalAgreement::new();
        let _ = split_hypothesis(Some("hello wor"), &mut agreement);
        let (stable, tentative) = split_hypothesis(Some("hello world"), &mut agreement);
        assert_eq!(stable.as_deref(), Some("hello "));
        assert_eq!(tentative.as_deref(), Some("world"));
        let joined = format!("{}{}", stable.unwrap(), tentative.unwrap());
        assert_eq!(joined, "hello world");
    }

    /// `None` (no decode output) yields an empty draft.
    #[test]
    fn no_partial_is_an_empty_draft() {
        let mut agreement = LocalAgreement::new();
        let (stable, tentative) = split_hypothesis(None, &mut agreement);
        assert_eq!(stable, None);
        assert_eq!(tentative, None);
    }
}
