// SPDX-License-Identifier: AGPL-3.0-or-later
//! Streaming backend adapter: wraps the streaming Zipformer
//! [`StreamingTranscriber`] as a [`StreamingBackend`] whose `poll`
//! returns the LocalAgreement-2 stabilized draft (stable prefix +
//! tentative tail) and endpoint finals.
//!
//! The draft split is a pure function ([`split_hypothesis`]) so it is
//! testable without weights; the adapter only shuttles audio and text.

use avoxado_core::{Hypothesis, ModelInfo, StreamCaps, StreamingBackend, Transcriber, Transcript};
use avoxado_draft::{LocalAgreement, split_graphemes_at};

use crate::StreamingTranscriber;

/// Split one raw partial into (stable, tentative) through the rolling
/// agreement: `stable` is what two consecutive hypotheses agreed on,
/// `tentative` is the remainder. Shared by the adapter and its tests.
pub fn split_hypothesis(
    partial: Option<&str>,
    agreement: &mut LocalAgreement,
) -> (Option<String>, Option<String>) {
    let Some(stable) = agreement.update(partial) else {
        // Nothing agreed: the whole partial is tentative (or there is
        // nothing at all).
        return (None, partial.map(str::to_owned));
    };
    let stable_len = avoxado_draft::grapheme_count(&stable);
    let tentative = partial.map(|raw| split_graphemes_at(raw, stable_len).1.to_owned());
    (Some(stable), tentative)
}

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
