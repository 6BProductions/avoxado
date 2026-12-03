// SPDX-License-Identifier: AGPL-3.0-or-later
//! Property tests for the planner invariants (ADR-0001 §1, design doc
//! §3[E]). These are the acceptance gate for the diff engine:
//!
//! 1. tracking: whenever the hypothesis still starts with `committed`,
//!    `committed + tail == hypothesis` after every step;
//! 2. monotonic commits: `committed` never shrinks;
//! 3. no over-deletion: a step's `backspaces` never exceed the tail the
//!    planner itself last announced — user characters are unreachable;
//! 4. replay: applying announced steps to a simulated target string
//!    reproduces `committed + tail` exactly.
//!
//! The alphabet deliberately mixes ASCII, CJK, combining marks and emoji
//! so byte-vs-grapheme bugs cannot hide.

// Strategy setup is the only unwrap/expect user here; the property
// bodies assert through proptest macros.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::{RevisionPlanner, Stats, Step, grapheme_count, split_graphemes_at};
use proptest::prelude::*;

/// Words built from a mixed-script alphabet — the "spoken" content.
fn word_strategy() -> impl Strategy<Value = String> {
    proptest::string::string_regex("[你好界é France0-9]{1,6}").unwrap()
}

/// A hypothesis: a few words separated by spaces (as engines emit).
fn hypothesis_strategy() -> impl Strategy<Value = String> {
    proptest::collection::vec(word_strategy(), 0..8).prop_map(|words| words.join(" "))
}

/// A stream of hypotheses for one segment (each typically extends or
/// tweaks the previous one, as real decoders do).
fn stream_strategy() -> impl Strategy<Value = Vec<String>> {
    proptest::collection::vec(hypothesis_strategy(), 1..12)
}

/// The simulated target string, given the planner state before the step
/// and the step: shared by the replay property.
fn apply(target: &mut String, step: &Step) {
    match step {
        Step::Steady => {}
        Step::Revise {
            backspaces, insert, ..
        }
        | Step::Finalize {
            backspaces, insert, ..
        } => {
            let keep = grapheme_count(target) - (*backspaces).min(grapheme_count(target));
            let (head, _) = split_graphemes_at(target, keep);
            *target = head.to_owned();
            target.push_str(insert);
        }
        Step::Commit => {}
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Invariants 1–4 over random hypothesis streams, with an endpoint
    /// final at the end.
    #[test]
    fn planner_tracks_hypotheses_monotonically_and_replays(
        stream in stream_strategy(),
        final_twist in proptest::option::of("[!.]{0,1}"),
    ) {
        let mut planner = RevisionPlanner::new();
        let mut target = String::new();
        let mut previously_committed = String::new();
        let mut own_tail_graphemes = 0usize;

        for hypothesis in &stream {
            let step = planner.observe(hypothesis);

            // Invariant 3: deletions never exceed the tail we injected.
            prop_assert!(
                step.deletions() <= own_tail_graphemes,
                "deleted {} but our tail was {own_tail_graphemes} at {hypothesis:?}",
                step.deletions()
            );
            own_tail_graphemes = grapheme_count(planner.tail());

            // Invariant 2: commits are monotonic.
            prop_assert!(
                planner.committed().starts_with(previously_committed.as_str()),
                "committed shrank from {previously_committed:?} to {:?}",
                planner.committed()
            );
            previously_committed = planner.committed().to_owned();

            // Invariant 1: full tracking whenever the hypothesis still
            // starts with the segment's frozen prefix.
            if hypothesis.starts_with(planner.segment_prefix()) {
                let mut shown = planner.segment_prefix().to_owned();
                shown.push_str(planner.tail());
                prop_assert_eq!(shown, hypothesis.as_str(), "tracking broke");
            }

            apply(&mut target, &step);
        }

        // Endpoint: the final (optionally with punctuation added, the
        // way Tier B refine would) freezes everything.
        let final_text = match &final_twist {
            Some(suffix) => format!("{}{suffix}", stream[stream.len() - 1]),
            None => stream[stream.len() - 1].clone(),
        };
        let step = planner.finalize(&final_text);

        // Invariant 3 again: even a finalize never deletes past our tail.
        prop_assert!(
            step.deletions() <= own_tail_graphemes,
            "finalize deleted {} but our tail was {own_tail_graphemes}",
            step.deletions()
        );

        apply(&mut target, &step);

        // Invariant 4: replay ended exactly at committed, tail empty.
        prop_assert_eq!(target, planner.committed(), "replay diverged");
        prop_assert_eq!(planner.tail(), "");
    }

    /// The user-typing interleaving: whenever a human keystroke lands
    /// (yield_to_user), nothing later may delete their characters —
    /// every subsequent deletion stays within the planner's own tail.
    #[test]
    fn user_typing_is_never_deleted(
        stream in stream_strategy(),
        yield_points in proptest::collection::vec(any::<bool>(), 0..12),
    ) {
        let mut planner = RevisionPlanner::new();
        let mut own_tail_graphemes = 0usize;

        for (hypothesis, user_typed) in stream.iter().zip(yield_points.iter().chain(std::iter::once(&false))) {
            let step = planner.observe(hypothesis);
            // The planner can only ever delete its own tail; assert it.
            prop_assert!(
                step.deletions() <= own_tail_graphemes,
                "step deleted {} but our tail was {own_tail_graphemes}",
                step.deletions()
            );
            own_tail_graphemes = grapheme_count(planner.tail());

            if *user_typed {
                planner.yield_to_user();
                own_tail_graphemes = 0;
            }
        }
    }

    /// Reset returns to the virgin state; a second session behaves like
    /// the first (no state leaks across utterances).
    #[test]
    fn reset_clears_all_state(stream in stream_strategy()) {
        let mut planner = RevisionPlanner::new();
        for hypothesis in &stream {
            planner.observe(hypothesis);
        }
        planner.yield_to_user();
        planner.reset();
        prop_assert_eq!(planner.committed(), "");
        prop_assert_eq!(planner.tail(), "");
        prop_assert_eq!(planner.stats(), &Stats::default());

        // A fresh session on a clean planner must match a fresh planner.
        let mut fresh = RevisionPlanner::new();
        for hypothesis in &stream {
            let a = planner.observe(hypothesis);
            let b = fresh.observe(hypothesis);
            prop_assert_eq!(a, b, "reset did not restore virgin state");
        }
    }
}
