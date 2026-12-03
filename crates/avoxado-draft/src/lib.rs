// SPDX-License-Identifier: AGPL-3.0-or-later
//! Draft text: stabilization and revision planning for continuous
//! dictation.
//!
//! Two pure, platform-free pieces:
//!
//! - [`LocalAgreement`] — the LocalAgreement-2 stabilizer. From a stream
//!   of raw partial hypotheses it extracts the prefix two consecutive
//!   hypotheses agree on, trimmed to a word boundary. That prefix drives
//!   the HUD's stable/tentative two-tone display and the "stable
//!   partial" latency metric; the revisable remainder is the tail.
//! - [`RevisionPlanner`] — the diff engine. It keeps the target-window
//!   model of ADR-0001: an immutable, monotonic `committed` prefix plus
//!   a revisable `tail`, and turns every new hypothesis into at most one
//!   [`Step`] — a minimal grapheme-level rewrite of the tail — or a
//!   commit boundary. The injector (a `Typer`) executes the step.
//!
//! Everything measures text in **grapheme clusters** (UAX #29), never
//! bytes: a revision's backspace count is the number of clusters to
//! remove, and a CJK cluster or a flag emoji is one unit like any other.
//! Platform emitters convert clusters to their own event units (UTF-16
//! pairs, terminal columns) at the edge.
//!
//! Invariants, each property-tested in this crate:
//! 1. whenever the model hypothesis still starts with `committed`,
//!    `committed + tail == hypothesis`;
//! 2. `committed` never shrinks;
//! 3. no [`Step`] ever deletes more graphemes than the tail this planner
//!    itself last injected — user-typed characters are untouchable, and
//!    [`RevisionPlanner::yield_to_user`] freezes the tail the moment the
//!    human types, so no later step can reach their text;
//! 4. replaying announced [`Step`]s on a string reproduces
//!    `committed + tail` exactly.

mod agreement;
mod diff;
mod window;

#[cfg(test)]
mod property_tests;

pub use agreement::{LocalAgreement, agreed_prefix, split_hypothesis};
pub use diff::{RevisionPlanner, Stats, Step};
pub use window::WindowedStream;

/// Count grapheme clusters (the engine's unit of length everywhere).
pub fn grapheme_count(text: &str) -> usize {
    unicode_segmentation::UnicodeSegmentation::graphemes(text, true).count()
}

/// Split `text` into (graphemes before `at`, graphemes from `at`).
/// `at` may exceed the length: the tail is then empty.
pub fn split_graphemes_at(text: &str, at: usize) -> (&str, &str) {
    // The split point is where cluster number `at` starts (0-based);
    // past the end, everything is head.
    let boundary = unicode_segmentation::UnicodeSegmentation::grapheme_indices(text, true)
        .nth(at)
        .map_or(text.len(), |(start, _)| start);
    text.split_at(boundary)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grapheme_counts_are_clusters_not_bytes() {
        assert_eq!(grapheme_count("hello"), 5);
        assert_eq!(grapheme_count("héllo"), 5);
        // Flag emoji: two code points, one cluster.
        assert_eq!(grapheme_count("🇫🇷x"), 2);
        // CJK is one cluster per character.
        assert_eq!(grapheme_count("你好"), 2);
        // ZWJ family emoji stays one cluster.
        assert_eq!(grapheme_count("👨‍👩‍👧"), 1);
    }

    #[test]
    fn splitting_respects_clusters() {
        let text = "aé🇫🇷你";
        let (head, tail) = split_graphemes_at(text, 2);
        assert_eq!(head, "aé");
        assert_eq!(tail, "🇫🇷你");
        // Out-of-range split point yields everything / nothing.
        assert_eq!(split_graphemes_at(text, 99), (text, ""));
        assert_eq!(split_graphemes_at(text, 0), ("", text));
    }
}
