// SPDX-License-Identifier: AGPL-3.0-or-later
//! The diff engine: from hypothesis updates to minimal tail rewrites.
//!
//! Target-window model (ADR-0001): the focused field is
//! `committed` + `tail` — `committed` is everything frozen at commit
//! boundaries (immutable, monotonic), `tail` is what this planner last
//! announced for injection and may still rewrite. One [`Step`] per
//! observation, minimal by construction: the rewrite deletes only the
//! divergent suffix of the old tail (in graphemes) and inserts the new
//! suffix, so stable text is never re-emitted.

use crate::grapheme_count;
use unicode_segmentation::UnicodeSegmentation;

/// One injector action. `backspaces` counts grapheme clusters to remove
/// from the caret backwards; `insert` is typed after them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// The target already matches the hypothesis: nothing to do.
    Steady,
    /// Rewrite the revisable tail in place.
    Revise {
        /// Grapheme clusters to delete behind the caret (Tier-3
        /// backspace count; also the flicker metric's unit).
        backspaces: usize,
        /// The tail text being replaced — platform tiers convert it to
        /// their own unit (UTF-16 lengths on macOS T1) without
        /// re-deriving it.
        delete: String,
        /// Text to type after the deletions.
        insert: String,
    },
    /// Endpoint: the tail is exactly right — freeze it as committed.
    /// No injection.
    Commit,
    /// Endpoint with a final text (refined, punctuated) that differs
    /// from the displayed tail: one atomic rewrite, then the boundary
    /// advances past it. The injector must treat this as a single
    /// action so a `Ctrl+Z`-friendly target sees one edit.
    Finalize {
        /// Grapheme clusters of the old tail to delete.
        backspaces: usize,
        /// The old tail text being replaced.
        delete: String,
        /// The final text to type in its place.
        insert: String,
    },
}

impl Step {
    /// Graphemes this step deletes. The planner guarantees this never
    /// exceeds the tail it injected itself.
    pub fn deletions(&self) -> usize {
        match self {
            Step::Steady | Step::Commit => 0,
            Step::Revise { backspaces, .. } | Step::Finalize { backspaces, .. } => *backspaces,
        }
    }

    /// Graphemes this step types.
    pub fn insertions(&self) -> usize {
        match self {
            Step::Steady | Step::Commit => 0,
            Step::Revise { insert, .. } | Step::Finalize { insert, .. } => grapheme_count(insert),
        }
    }
}

/// Running counters — the flicker metric lives here.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Stats {
    /// Tail rewrites issued.
    pub revisions: u64,
    /// Graphemes deleted across all rewrites.
    pub deleted: u64,
    /// Graphemes typed across all rewrites.
    pub typed: u64,
    /// Graphemes committed (immutable text so far).
    pub committed: u64,
    /// Observations where the hypothesis no longer started with the
    /// segment's frozen prefix (the model rewrote text this session had
    /// already frozen). Bounded drift: the tail still tracks the
    /// suffix, and the next endpoint resolves the divergence.
    pub drifts: u64,
}

impl Stats {
    /// Chars rewritten per committed char — the acceptance metric.
    /// Zero when nothing is committed yet (avoid a divide by zero).
    pub fn flicker(&self) -> f64 {
        if self.committed == 0 {
            0.0
        } else {
            (self.deleted + self.typed) as f64 / self.committed as f64
        }
    }
}

/// The target-window state machine. Pure: it models text, it never
/// touches a keyboard — the session applies [`Step`]s through a `Typer`.
#[derive(Debug, Default)]
pub struct RevisionPlanner {
    committed: String,
    /// The frozen part of the **current segment** — text this planner
    /// injected and froze via [`RevisionPlanner::yield_to_user`]. The
    /// live hypothesis continues to start with it (it was spoken in
    /// this segment), so `observe` skips past it. Reset at endpoints,
    /// because a finalized segment's text never reappears in the next
    /// segment's hypothesis.
    segment_prefix: String,
    tail: String,
    /// Set by `finalize`: the next observation begins a new segment,
    /// whose hypothesis starts from zero.
    fresh_segment: bool,
    stats: Stats,
}

impl RevisionPlanner {
    /// Fresh planner, empty window.
    pub fn new() -> Self {
        Self::default()
    }

    /// The immutable prefix (what is already frozen in the target).
    pub fn committed(&self) -> &str {
        &self.committed
    }

    /// The revisable tail as last announced for injection.
    pub fn tail(&self) -> &str {
        &self.tail
    }

    /// The frozen prefix of the current segment. Invariant: whenever the
    /// hypothesis starts with this, `segment_prefix + tail` equals the
    /// hypothesis. For the first segment this equals `committed`.
    pub fn segment_prefix(&self) -> &str {
        &self.segment_prefix
    }

    /// Counters so far.
    pub fn stats(&self) -> &Stats {
        &self.stats
    }

    /// A new full hypothesis for the live segment. The tail is re-aimed
    /// at the hypothesis's suffix past the committed prefix (by
    /// graphemes), and the minimal rewrite is returned.
    ///
    /// When the hypothesis starts with `committed` (the normal case) the
    /// invariant `committed + tail == hypothesis` holds after this call.
    /// When it does not — the model rewrote settled text — the tail
    /// still tracks the suffix and a drift is counted; the divergence
    /// survives until the next [`RevisionPlanner::finalize`], which is
    /// exactly why finals, not partials, are trusted.
    pub fn observe(&mut self, hypothesis: &str) -> Step {
        if self.fresh_segment {
            // A finalized segment's text never reappears in the next
            // segment's hypothesis: start tracking from zero.
            self.fresh_segment = false;
            self.segment_prefix.clear();
        }
        let frozen = grapheme_count(&self.segment_prefix);
        let (_, new_tail) = crate::split_graphemes_at(hypothesis, frozen);
        if !hypothesis.starts_with(self.segment_prefix.as_str()) {
            self.stats.drifts += 1;
        }
        self.rewrite_tail(new_tail).unwrap_or(Step::Steady)
    }

    /// T5 tracking: measure drift against the segment's frozen prefix
    /// without touching the tail — in append-only mode the target never
    /// holds a tail, so the planner's tail stays empty and only
    /// [`RevisionPlanner::commit`] moves the boundary.
    pub fn observe_draft(&mut self, hypothesis: &str) {
        if self.fresh_segment {
            self.fresh_segment = false;
            self.segment_prefix.clear();
        }
        if !hypothesis.starts_with(self.segment_prefix.as_str()) {
            self.stats.drifts += 1;
        }
    }

    /// Endpoint: the segment's final text (post-refine) replaces the
    /// displayed tail atomically, then the boundary advances past it.
    /// The tail must be empty afterwards: what the injector showed is
    /// now committed and untouchable.
    pub fn finalize(&mut self, final_text: &str) -> Step {
        let old_tail = std::mem::take(&mut self.tail);
        self.commit_text(final_text);
        // Segment over: whatever comes next is a new hypothesis stream.
        self.segment_prefix.clear();
        self.fresh_segment = true;
        if old_tail == final_text {
            // The displayed tail was already the final: freeze in place.
            return Step::Commit;
        }
        // Minimal rewrite of old tail → final, then freeze.
        let common = common_grapheme_prefix_len(&old_tail, final_text);
        let backspaces = grapheme_count(&old_tail) - common;
        let delete = crate::split_graphemes_at(&old_tail, common).1.to_owned();
        let insert = crate::split_graphemes_at(final_text, common).1.to_owned();
        Step::Finalize {
            backspaces,
            delete,
            insert,
        }
    }

    /// Append-only commit for T5 (no tail was ever injected): the final
    /// text is new committed text, typed once at the boundary. The
    /// commit doubles as the segment close — the next hypothesis starts
    /// a fresh segment for drift purposes.
    pub fn commit(&mut self, final_text: &str) {
        self.commit_text(final_text);
        self.segment_prefix.clear();
        self.fresh_segment = true;
    }

    /// The human typed. Freeze the tail exactly as currently displayed
    /// (never rewrite it, never delete it) so their characters and ours
    /// both stay put, and restart revision from the new boundary.
    pub fn yield_to_user(&mut self) {
        let tail = std::mem::take(&mut self.tail);
        self.committed.push_str(&tail);
        self.segment_prefix.push_str(&tail);
        self.stats.committed += grapheme_count(&tail) as u64;
    }

    /// Session over or target lost: the next utterance starts clean.
    pub fn reset(&mut self) {
        self.committed.clear();
        self.segment_prefix.clear();
        self.tail.clear();
        self.fresh_segment = false;
        self.stats = Stats::default();
    }

    /// Aim the tail at `new_tail` and produce the minimal rewrite of the
    /// previously announced tail.
    fn rewrite_tail(&mut self, new_tail: &str) -> Option<Step> {
        let old = std::mem::replace(&mut self.tail, new_tail.to_owned());
        let common = common_grapheme_prefix_len(&old, new_tail);
        let backspaces = grapheme_count(&old) - common;
        let insert = crate::split_graphemes_at(new_tail, common).1.to_owned();
        if backspaces == 0 && insert.is_empty() {
            return None;
        }
        self.stats.revisions += 1;
        self.stats.deleted += backspaces as u64;
        self.stats.typed += grapheme_count(&insert) as u64;
        // `delete` is the divergent suffix, not the whole old tail: the
        // shared prefix stays in the target untouched.
        let delete = crate::split_graphemes_at(&old, common).1.to_owned();
        Some(Step::Revise {
            backspaces,
            delete,
            insert,
        })
    }

    /// Grow the committed prefix and its counter.
    fn commit_text(&mut self, text: &str) {
        self.committed.push_str(text);
        self.stats.committed += grapheme_count(text) as u64;
    }
}

/// Longest common prefix of two strings, in grapheme clusters.
fn common_grapheme_prefix_len(a: &str, b: &str) -> usize {
    a.graphemes(true)
        .zip(b.graphemes(true))
        .take_while(|(ga, gb)| ga == gb)
        .count()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn first_observation_types_the_whole_tail() {
        let mut planner = RevisionPlanner::new();
        let step = planner.observe("hello");
        assert_eq!(
            step,
            Step::Revise {
                backspaces: 0,
                delete: "".to_owned(),
                insert: "hello".to_owned(),
            }
        );
        assert_eq!(planner.tail(), "hello");
        assert_eq!(planner.committed(), "");
    }

    #[test]
    fn a_growing_hypothesis_only_appends() {
        let mut planner = RevisionPlanner::new();
        planner.observe("hello wor");
        let step = planner.observe("hello world");
        assert_eq!(
            step,
            Step::Revise {
                backspaces: 0,
                delete: "".to_owned(),
                insert: "ld".to_owned(),
            }
        );
    }

    #[test]
    fn a_rewritten_word_backspaces_only_the_divergence() {
        let mut planner = RevisionPlanner::new();
        planner.observe("hello worle");
        let step = planner.observe("hello world");
        // "e" → "d": one deletion, one insertion — `delete` names the
        // divergent suffix the platform tier replaces.
        assert_eq!(
            step,
            Step::Revise {
                backspaces: 1,
                delete: "e".to_owned(),
                insert: "d".to_owned(),
            }
        );
    }

    #[test]
    fn an_identical_hypothesis_is_steady() {
        let mut planner = RevisionPlanner::new();
        planner.observe("hello");
        assert_eq!(planner.observe("hello"), Step::Steady);
    }

    #[test]
    fn finalize_freezes_and_the_tail_restarts() {
        let mut planner = RevisionPlanner::new();
        planner.observe("hello wor");
        let step = planner.finalize("Hello, world.");
        // Rewrites the tail to the refined final, then commits it.
        let Step::Finalize {
            backspaces, insert, ..
        } = step
        else {
            panic!("expected Finalize, got {step:?}");
        };
        assert_eq!(backspaces, 9);
        assert_eq!(insert, "Hello, world.");
        assert_eq!(planner.committed(), "Hello, world.");
        assert_eq!(planner.tail(), "");
        // The next segment starts typing past the boundary.
        let step = planner.observe("next part");
        assert_eq!(
            step,
            Step::Revise {
                backspaces: 0,
                delete: "".to_owned(),
                insert: "next part".to_owned(),
            }
        );
    }

    #[test]
    fn finalize_with_a_matching_tail_commits_without_typing() {
        let mut planner = RevisionPlanner::new();
        planner.observe("hello world");
        assert_eq!(planner.finalize("hello world"), Step::Commit);
        assert_eq!(planner.committed(), "hello world");
        assert_eq!(planner.tail(), "");
    }

    #[test]
    fn yield_to_user_freezes_the_tail_without_touching_it() {
        let mut planner = RevisionPlanner::new();
        planner.observe("hello wor");
        planner.yield_to_user();
        assert_eq!(planner.committed(), "hello wor");
        assert_eq!(planner.tail(), "");
        // The next observation types after the user's text, never
        // through it.
        assert_eq!(
            planner.observe("hello world"),
            Step::Revise {
                backspaces: 0,
                delete: "".to_owned(),
                insert: "ld".to_owned(),
            }
        );
    }

    #[test]
    fn drift_keeps_the_suffix_tracking() {
        let mut planner = RevisionPlanner::new();
        planner.observe("one two");
        // The user types; the spoken prefix freezes inside the segment.
        planner.yield_to_user(); // committed = segment_prefix = "one two"
        // The model now insists the first word was different: frozen
        // text stays (it is immutable), the tail tracks the suffix.
        let step = planner.observe("a two three");
        assert!(matches!(step, Step::Revise { backspaces: 0, .. }));
        assert_eq!(planner.stats().drifts, 1);
        assert_eq!(planner.committed(), "one two");
    }

    #[test]
    fn flicker_counts_rewrites_per_committed_char() {
        let mut planner = RevisionPlanner::new();
        planner.observe("hello wor"); // types 9
        planner.observe("hello world"); // types 2 more, deletes 0
        planner.finalize("hello world"); // tail matches: pure commit
        let stats = planner.stats();
        assert_eq!(stats.revisions, 2);
        assert_eq!(stats.deleted, 0);
        assert_eq!(stats.typed, 11);
        assert_eq!(stats.committed, 11);
        assert!((stats.flicker() - 1.0).abs() < 1e-9);
    }
}

#[cfg(test)]
mod t5_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    /// The T5 flow: track drafts, commit finals — the tail stays empty
    /// because append-only never injects one, and each commit closes the
    /// segment (the next hypothesis is fresh, not a continuation).
    #[test]
    fn append_only_tracks_and_commits_without_a_tail() {
        let mut planner = RevisionPlanner::new();
        planner.observe_draft("hello wor");
        assert_eq!(planner.tail(), "");
        assert_eq!(planner.stats().drifts, 0);
        planner.commit("hello world");
        assert_eq!(planner.committed(), "hello world");
        assert_eq!(planner.tail(), "");
        // The next segment's unrelated text is not "drift": commits are
        // segment boundaries in append-only mode.
        planner.observe_draft("next sentence");
        assert_eq!(planner.stats().drifts, 0);
        planner.commit("next sentence");
        assert_eq!(planner.committed(), "hello worldnext sentence");
    }
}
