//! Hint scoring for the cold-window engine.
//!
//! Implements the `HintScorer` trait declared in
//! `skrills_analyze::cold_window::traits`. The default scoring
//! formula is:
//!
//! ```text
//! score = (frequency * FREQUENCY_WEIGHT + impact * IMPACT_WEIGHT)
//!         / (ease_score + 1.0)
//!         * recency_factor
//!
//! recency_factor = exp(-ln 2 * age_days / HALF_LIFE_DAYS)   (0.5 at one half-life)
//! ```
//!
//! Defaults: `FREQUENCY_WEIGHT = 2.0`, `IMPACT_WEIGHT = 1.5`,
//! `HALF_LIFE_DAYS = 14`. Pins are not known here: the dashboard's
//! hint pane holds them and sorts pinned hints first itself.
//!
//! For another ordering, such as severity-first for incident
//! response, implement your own `HintScorer`.
//!
//! This module does not depend on `skrills_analyze`. The
//! `HintScorer` trait is defined in `skrills_analyze::cold_window::traits`;
//! `skrills_analyze::cold_window::engine::DefaultHintScorer` is the
//! adapter that wraps [`MultiSignalScorer`] for the engine, see its
//! definition for the boundary contract.

use skrills_snapshot::{Hint, Score, ScoredHint};

/// Weight applied to the `frequency` signal in the default formula.
pub const FREQUENCY_WEIGHT: f64 = 2.0;

/// Weight applied to the `impact` signal in the default formula.
pub const IMPACT_WEIGHT: f64 = 1.5;

/// Half-life (days) for the recency decay term.
pub const HALF_LIFE_DAYS: f64 = 14.0;

/// Default cold-window hint scorer.
#[derive(Debug, Clone, Copy, Default)]
pub struct MultiSignalScorer;

/// Upper end of the documented `Hint::ease_score` range.
const MAX_EASE_SCORE: f64 = 10.0;

/// Ceiling for `impact` and `age_days`. Far above any real value, and small
/// enough that `impact * weight` stays finite and `0 * impact` is 0, not NaN.
const MAX_SIGNAL: f64 = 1.0e12;

/// `value` if it is finite and non-negative, else the nearest valid value
/// (NaN and negatives become 0, +inf and huge values become `MAX_SIGNAL`).
fn finite_non_negative(value: f64) -> f64 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, MAX_SIGNAL)
    }
}

impl MultiSignalScorer {
    /// Create the scorer.
    pub fn new() -> Self {
        Self
    }

    /// Compute the score for a single hint.
    ///
    /// Inputs are clamped to their documented ranges first (`ease_score` to
    /// 0-10, `impact` and `age_days` to non-negative, NaN to 0), so a malformed
    /// hint cannot score infinite or NaN and pin itself to either end.
    pub fn score_one(&self, hint: &Hint) -> Score {
        let impact = finite_non_negative(hint.impact);
        let ease = finite_non_negative(hint.ease_score).min(MAX_EASE_SCORE);
        let age_days = finite_non_negative(hint.age_days);
        let numerator = (hint.frequency as f64) * FREQUENCY_WEIGHT + impact * IMPACT_WEIGHT;
        let denominator = ease + 1.0;
        // A true half-life: the factor is 0.5 when `age_days == HALF_LIFE_DAYS`.
        let recency = (-std::f64::consts::LN_2 * age_days / HALF_LIFE_DAYS).exp();
        let score = (numerator / denominator) * recency;
        // A non-finite score would sort first under `total_cmp`.
        Score::new(if score.is_finite() { score } else { 0.0 })
    }

    /// Rank `hints` by computed score, highest first, all unpinned.
    pub fn rank(&self, hints: Vec<Hint>) -> Vec<ScoredHint> {
        let mut scored: Vec<ScoredHint> = hints
            .into_iter()
            .map(|hint| ScoredHint {
                score: self.score_one(&hint),
                hint,
                pinned: false,
            })
            .collect();
        scored.sort_by(|a, b| b.score.total_cmp(&a.score));
        scored
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrills_snapshot::{HintCategory, HintSignals};

    /// Sets the signals directly: some tests need values that
    /// `Hint::new` refuses.
    fn hint(uri: &str, frequency: u32, impact: f64, ease: f64, age: f64) -> Hint {
        let mut hint = Hint::new(uri, HintCategory::Token, "test", HintSignals::default()).unwrap();
        hint.frequency = frequency;
        hint.impact = impact;
        hint.ease_score = ease;
        hint.age_days = age;
        hint
    }

    #[test]
    fn defaults_match_spec() {
        // (5 * 2.0 + 4 * 1.5) / (3 + 1), one half-life old.
        let score = MultiSignalScorer::new().score_one(&hint("h", 5, 4.0, 3.0, 14.0));
        assert!((score.get() - 2.0).abs() < 1e-9, "scored {}", score.get());
    }

    #[test]
    fn higher_frequency_outranks_lower_when_others_equal() {
        let s = MultiSignalScorer::new();
        let h_low = hint("low", 1, 5.0, 5.0, 0.0);
        let h_hi = hint("hi", 10, 5.0, 5.0, 0.0);
        assert!(s.score_one(&h_hi) > s.score_one(&h_low));
    }

    #[test]
    fn higher_impact_outranks_lower_when_others_equal() {
        let s = MultiSignalScorer::new();
        let h_low = hint("low", 5, 1.0, 5.0, 0.0);
        let h_hi = hint("hi", 5, 9.0, 5.0, 0.0);
        assert!(s.score_one(&h_hi) > s.score_one(&h_low));
    }

    #[test]
    fn higher_ease_lowers_priority() {
        // Ease is in the denominator, high ease means "easy fix,
        // don't surface loudly" so the score goes down. This matches
        // the spec formula: frequency * impact / ease emphasizes
        // hints that are simultaneously high-frequency, high-impact,
        // and hard to fix (i.e., the ones that matter most).
        let s = MultiSignalScorer::new();
        let h_hard = hint("hard", 5, 5.0, 1.0, 0.0);
        let h_easy = hint("easy", 5, 5.0, 9.0, 0.0);
        assert!(s.score_one(&h_easy) < s.score_one(&h_hard));
    }

    #[test]
    fn newer_hint_outranks_older_when_others_equal() {
        let s = MultiSignalScorer::new();
        let h_old = hint("old", 5, 5.0, 5.0, 30.0);
        let h_new = hint("new", 5, 5.0, 5.0, 0.0);
        assert!(s.score_one(&h_new) > s.score_one(&h_old));
    }

    #[test]
    fn rank_sorts_descending_by_score() {
        let s = MultiSignalScorer::new();
        let hints = vec![
            hint("a", 1, 1.0, 5.0, 0.0),
            hint("b", 10, 9.0, 1.0, 0.0),
            hint("c", 5, 5.0, 5.0, 0.0),
        ];
        let ranked = s.rank(hints);
        assert!(ranked[0].score >= ranked[1].score);
        assert!(ranked[1].score >= ranked[2].score);
        assert_eq!(ranked[0].hint.uri, "b");
    }

    #[test]
    fn empty_hint_list_yields_empty_ranking() {
        let s = MultiSignalScorer::new();
        let ranked = s.rank(vec![]);
        assert!(ranked.is_empty());
    }

    #[test]
    fn recency_decay_is_exponential() {
        let s = MultiSignalScorer::new();
        let h_now = hint("now", 5, 5.0, 5.0, 0.0);
        let h_one_halflife = hint("h1", 5, 5.0, 5.0, 14.0);
        let s_now = s.score_one(&h_now).get();
        let s_decayed = s.score_one(&h_one_halflife).get();
        // IN-27: after one half-life the score is exactly half, not 1/e.
        let ratio = s_decayed / s_now;
        assert!((ratio - 0.5).abs() < 1e-9, "ratio was {ratio}");
    }

    /// IN-9: out-of-range inputs are clamped, so no hint scores inf or NaN.
    #[test]
    fn malformed_hint_inputs_cannot_produce_non_finite_scores() {
        let s = MultiSignalScorer::new();
        for h in [
            hint("neg-ease", 5, 5.0, -1.0, 0.0),
            hint("nan-ease", 5, 5.0, f64::NAN, 0.0),
            hint("neg-age", 5, 5.0, 1.0, -1000.0),
            hint("nan-age", 5, 5.0, 1.0, f64::NAN),
            hint("nan-impact", 5, f64::NAN, 1.0, 0.0),
            hint("inf-ease", 5, 5.0, f64::INFINITY, 0.0),
        ] {
            let score = s.score_one(&h).get();
            assert!(score.is_finite(), "{} scored {score}", h.uri);
        }
        // ease = -1 used to divide by zero and pin the hint to the top; it now
        // scores like ease = 0.
        assert_eq!(
            s.score_one(&hint("a", 5, 5.0, -1.0, 0.0)),
            s.score_one(&hint("b", 5, 5.0, 0.0, 0.0))
        );
        // ease above the documented 0-10 range scores like ease = 10.
        assert_eq!(
            s.score_one(&hint("a", 5, 5.0, 1000.0, 0.0)),
            s.score_one(&hint("b", 5, 5.0, 10.0, 0.0))
        );
    }

    #[test]
    fn huge_impact_with_full_decay_scores_zero_not_nan() {
        let s = MultiSignalScorer::new();
        for h in [
            hint("max-impact-old", 1, f64::MAX, 0.0, 1.0e6),
            hint("inf-impact-old", 1, f64::INFINITY, 0.0, f64::INFINITY),
            hint("inf-impact-new", 1, f64::INFINITY, 0.0, 0.0),
        ] {
            let score = s.score_one(&h).get();
            assert!(score.is_finite(), "{} scored {score}", h.uri);
        }
        let ranked = s.rank(vec![
            hint("inf-impact-old", 1, f64::INFINITY, 0.0, f64::INFINITY),
            hint("normal", 5, 5.0, 1.0, 0.0),
        ]);
        assert_eq!(ranked[0].hint.uri, "normal");
    }
}
