// SPDX-License-Identifier: AGPL-3.0-or-later
//! LocalAgreement-2: a partial hypothesis is "stable" when two
//! consecutive decoder outputs agree on it. Cheap (one string compare
//! per poll), assumption-light (no decoder internals), and it bounds
//! visible churn without ever re-decoding.

/// The longest common prefix of two consecutive hypotheses, trimmed back
/// to a word boundary **inside the current hypothesis** — never past it.
///
/// Trimming rule: if the common prefix ends exactly at a word-boundary
/// end of the current hypothesis, it is kept whole (the decoder closed a
/// word; don't hold it hostage). Otherwise the prefix is cut back to the
/// last completed boundary, so no partial word is ever announced as
/// stable. `None` when there is nothing agreed (either side missing, or
/// zero common characters).
pub fn agreed_prefix(previous: Option<&str>, current: Option<&str>) -> Option<String> {
    let (Some(previous), Some(current)) = (previous, current) else {
        return None;
    };
    if previous.is_empty() || current.is_empty() {
        return None;
    }

    let common = common_prefix_len(previous, current);
    if common == 0 {
        return None;
    }

    // Locate word-boundary ends of the current hypothesis up to `common`.
    let mut boundary_end = 0usize;
    let mut exact_end = false;
    for (start, piece) in
        unicode_segmentation::UnicodeSegmentation::split_word_bound_indices(current)
    {
        let end = start + piece.len();
        if end > common {
            break;
        }
        if end == common {
            exact_end = true;
        }
        boundary_end = end;
    }
    if exact_end {
        Some(current[..common].to_owned())
    } else if boundary_end > 0 {
        Some(current[..boundary_end].to_owned())
    } else {
        // Everything common lives inside the first word: nothing stable.
        None
    }
}

/// Byte length of the longest common prefix of two strings, advanced by
/// whole characters.
fn common_prefix_len(a: &str, b: &str) -> usize {
    let mut end = 0usize;
    for (ca, cb) in a.chars().zip(b.chars()) {
        if ca != cb {
            break;
        }
        end += ca.len_utf8();
    }
    end
}

/// Split one raw partial into (stable, tentative) through a rolling
/// agreement: `stable` is what two consecutive hypotheses agreed on,
/// `tentative` is the remainder. The draft pipeline's standard
/// raw-partial-to-draft step (streaming adapters and the windowed lane
/// share it).
pub fn split_hypothesis(
    partial: Option<&str>,
    agreement: &mut LocalAgreement,
) -> (Option<String>, Option<String>) {
    let Some(stable) = agreement.update(partial) else {
        // Nothing agreed: the whole partial is tentative (or there is
        // nothing at all).
        return (None, partial.map(str::to_owned));
    };
    let stable_len = crate::grapheme_count(&stable);
    let tentative = partial.map(|raw| crate::split_graphemes_at(raw, stable_len).1.to_owned());
    (Some(stable), tentative)
}

/// Rolling LocalAgreement-2 state: feed raw partials, get the agreed
/// prefix. A `None` hypothesis (endpoint, empty decode) clears the
/// memory — the next utterance starts from scratch.
#[derive(Debug, Default)]
pub struct LocalAgreement {
    previous: Option<String>,
}

impl LocalAgreement {
    /// Fresh stabilizer.
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one raw partial; receive what two consecutive hypotheses
    /// now agree on (word-bounded), if anything.
    pub fn update(&mut self, hypothesis: Option<&str>) -> Option<String> {
        let agreed = agreed_prefix(self.previous.as_deref(), hypothesis);
        self.previous = hypothesis.map(str::to_owned);
        agreed
    }

    /// Forget the previous hypothesis (endpoint or session boundary).
    pub fn reset(&mut self) {
        self.previous = None;
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn two_matching_hypotheses_stabilize() {
        let mut agree = LocalAgreement::new();
        assert_eq!(agree.update(Some("hello wor")), None);
        assert_eq!(agree.update(Some("hello worl")).as_deref(), Some("hello "));
    }

    #[test]
    fn a_word_completed_by_the_hypothesis_end_is_stable() {
        let mut agree = LocalAgreement::new();
        agree.update(Some("hello world"));
        // Both end at the word boundary: the whole text is agreed.
        assert_eq!(
            agree.update(Some("hello world")).as_deref(),
            Some("hello world")
        );
    }

    #[test]
    fn disagreement_stays_unstable() {
        let mut agree = LocalAgreement::new();
        agree.update(Some("the cat sat"));
        // Rewrote the first word: nothing is agreed.
        assert_eq!(agree.update(Some("a cat sat")), None);
    }

    #[test]
    fn agreement_ending_at_a_word_boundary_is_kept_whole() {
        let mut agree = LocalAgreement::new();
        agree.update(Some("one two three"));
        // The previous hypothesis ended exactly at "three", a word end
        // of the current one too — the full common prefix is stable.
        assert_eq!(
            agree.update(Some("one two three four")).as_deref(),
            Some("one two three")
        );
    }

    #[test]
    fn multibyte_prefixes_cut_on_characters() {
        let mut agree = LocalAgreement::new();
        agree.update(Some("你好世"));
        // CJK characters are individual word bounds, so both agreed
        // characters stabilize.
        assert_eq!(agree.update(Some("你好界")).as_deref(), Some("你好"));
    }

    #[test]
    fn a_missing_hypothesis_clears_memory() {
        let mut agree = LocalAgreement::new();
        agree.update(Some("hello"));
        assert_eq!(agree.update(None), None);
        // The endpoint wiped the slate: an unrelated new utterance does
        // not "agree" with the old one's ghost.
        assert_eq!(agree.update(Some("hello")), None);
    }

    #[test]
    fn a_shrinking_hypothesis_stabilizes_only_its_whole_words() {
        let mut agree = LocalAgreement::new();
        agree.update(Some("abcd"));
        // Current hypothesis is "ab": its only word-bound end is 2, so
        // the full common prefix stabilizes.
        assert_eq!(agree.update(Some("ab")).as_deref(), Some("ab"));
    }
}
