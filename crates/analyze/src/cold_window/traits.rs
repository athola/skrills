//! Strategy traits for the cold-window engine.
//!
//! Each trait declares a contract; default implementations:
//!
//! | Trait | Default impl | Crate |
//! |---|---|---|
//! | [`AlertPolicy`] | `LayeredAlertPolicy` | `analyze::cold_window::alert` |
//! | [`HintScorer`] | `MultiSignalScorer`  | `skrills-intelligence` |
//! | [`SnapshotDiff`] | `FieldwiseDiff`    | `analyze::cold_window::diff` |
//!
//! All traits are kept object-safe so the engine can store them as
//! `Box<dyn Trait>` and accept user overrides at runtime. The
//! `traits_are_object_safe` test below exists exactly to catch any
//! accidental loss of object-safety during evolution.

use std::collections::HashMap;

use skrills_snapshot::{
    Alert, BudgetCeiling, Fingerprint, Hint, ScoredHint, TokenTotal, WindowSnapshot,
};

/// Per-alert hysteresis state carried forward across ticks.
///
/// Changed only through [`AlertHistory`], so the dwell count and the
/// cleared flag cannot disagree.
#[derive(Debug, Clone)]
pub struct AlertState {
    pub(crate) fired_at_ms: u64,
    pub(crate) dwell_ticks: u32,
    pub(crate) cleared: bool,
    /// `high_clear` of the band that was last active. Separates a true
    /// clear (the signal dropped to or below it) from a brief dip into
    /// the hysteresis zone above it. Spec § 3.4 (B6 re-arm gate).
    pub(crate) last_high_clear: Option<f64>,
}

impl AlertState {
    /// When the alert first fired since its last true clear (UNIX
    /// epoch ms).
    #[must_use]
    pub fn fired_at_ms(&self) -> u64 {
        self.fired_at_ms
    }

    /// How many consecutive ticks the underlying condition has held.
    #[must_use]
    pub fn dwell_ticks(&self) -> u32 {
        self.dwell_ticks
    }

    /// Whether the condition has truly cleared since it last held.
    #[must_use]
    pub fn is_cleared(&self) -> bool {
        self.cleared
    }
}

/// Hysteresis state across all known alert fingerprints.
///
/// A policy calls [`Self::clear_inactive`] once per tick and then
/// [`Self::record_active`] for every alert whose condition holds.
#[derive(Debug, Default, Clone)]
pub struct AlertHistory {
    pub(crate) fingerprints: HashMap<Fingerprint, AlertState>,
}

impl AlertHistory {
    /// Construct an empty history (warmup state).
    pub fn new() -> Self {
        Self::default()
    }

    /// State of one alert, if its condition has ever held.
    #[must_use]
    pub fn get(&self, fingerprint: &str) -> Option<&AlertState> {
        self.fingerprints.get(fingerprint)
    }

    /// Whether an alert that has fired is still held up by hysteresis:
    /// `signal` is above the `high_clear` it was last active with.
    #[must_use]
    pub fn is_held(&self, fingerprint: &str, signal: f64, min_dwell_ticks: u32) -> bool {
        self.get(fingerprint).is_some_and(|state| {
            !state.cleared
                && state.dwell_ticks >= min_dwell_ticks
                && state.last_high_clear.is_some_and(|clear| signal > clear)
        })
    }

    /// Clear every alert that `is_active` rejects and whose signal has
    /// dropped to or below its `high_clear`, which restarts its dwell.
    ///
    /// Inside the hysteresis zone, between `high_clear` and the firing
    /// threshold, nothing changes. Otherwise a signal bouncing there
    /// would reset and rebuild its dwell in turn, defeating both
    /// min-dwell and hysteresis (FAA AC 25.1322-1 § 5.3, ISA-18.2).
    pub fn clear_inactive(&mut self, signal: f64, is_active: impl Fn(&str) -> bool) {
        for (fingerprint, state) in &mut self.fingerprints {
            let below_clear = state.last_high_clear.is_none_or(|clear| signal <= clear);
            if below_clear && !is_active(fingerprint.as_str()) {
                state.dwell_ticks = 0;
                state.cleared = true;
            }
        }
    }

    /// Count one more tick on which the alert's condition holds, and
    /// return its state. The alert should fire once
    /// [`AlertState::dwell_ticks`] reaches `min_dwell_ticks`; the tick
    /// that gets there sets [`AlertState::fired_at_ms`].
    pub fn record_active(
        &mut self,
        fingerprint: &str,
        high_clear: f64,
        timestamp_ms: u64,
        min_dwell_ticks: u32,
    ) -> &AlertState {
        let state = self
            .fingerprints
            .entry(fingerprint.into())
            .or_insert(AlertState {
                fired_at_ms: timestamp_ms,
                dwell_ticks: 0,
                cleared: false,
                last_high_clear: None,
            });
        state.dwell_ticks = state.dwell_ticks.saturating_add(1);
        state.cleared = false;
        state.last_high_clear = Some(high_clear);
        // Dwell restarts only on a true clear, so this is the first
        // firing since then.
        if state.dwell_ticks == min_dwell_ticks {
            state.fired_at_ms = timestamp_ms;
        }
        state
    }
}

/// Decide which alerts fire on each tick.
///
/// Implementations apply hysteresis bands, min-dwell timers, and the
/// 4-tier severity classification. The default
/// implementation is `LayeredAlertPolicy` in [`super::alert`].
///
/// Mutates `history` so dwell counters increment even on ticks where
/// the condition holds but min-dwell has not yet been satisfied. This
/// is what lets a `min_dwell = 2` policy actually fire on the second
/// tick that observes the condition rather than waiting forever.
pub trait AlertPolicy: Send + Sync {
    /// Evaluate alerts and update history. Returns the alert list to
    /// be included in `curr.alerts`.
    fn evaluate(
        &self,
        prev: &WindowSnapshot,
        curr: &WindowSnapshot,
        history: &mut AlertHistory,
    ) -> Vec<Alert>;

    /// The hard token ceiling this policy alerts on, if it has one. The
    /// engine engages its kill switch at the same ceiling, so the two
    /// cannot disagree.
    fn budget_ceiling(&self) -> Option<BudgetCeiling> {
        None
    }
}

/// Rank a list of hints into a `ScoredHint` vector.
///
/// The default implementation `MultiSignalScorer` (in `skrills-intelligence`) extends
/// the existing `skrills_intelligence::recommend::scorer` machinery
/// with a recency-weighted ratio.
pub trait HintScorer: Send + Sync {
    /// Compute scores and return hints ranked from highest score to
    /// lowest. Pinned hints sort to the top regardless of score.
    fn rank(&self, hints: Vec<Hint>) -> Vec<ScoredHint>;
}

/// One field that changed between two snapshots and is considered
/// alertable by the active [`SnapshotDiff`] policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffField {
    /// Total token count changed beyond the configured tolerance.
    TokenTotal {
        /// Previous total tokens.
        before: TokenTotal,
        /// New total tokens.
        after: TokenTotal,
    },
    /// A skill appeared in the snapshot.
    SkillAdded(String),
    /// A skill was removed from the snapshot.
    SkillRemoved(String),
    /// A plugin appeared in the snapshot.
    PluginAdded(String),
    /// A plugin was removed from the snapshot.
    PluginRemoved(String),
    /// A skill's validation status flipped.
    ValidationTransition {
        /// Skill URI.
        uri: String,
        /// Previous validity.
        from: bool,
        /// New validity.
        to: bool,
    },
}

/// Decide what fields changed enough between two snapshots to be
/// worth alerting on.
///
/// The default implementation `FieldwiseDiff` (in [`super::diff`]) applies
/// declarative per-field rules: ±2% tolerance on token counts,
/// always-alert on skill/plugin add/remove, never-alert on
/// timestamps.
pub trait SnapshotDiff: Send + Sync {
    /// Return the alertable fields between `prev` and `curr`; an empty
    /// vector means nothing changed enough to report. The engine does
    /// not gate alert evaluation on it (see
    /// `ColdWindowEngine::diff_snapshots`).
    fn is_alertable(&self, prev: &WindowSnapshot, curr: &WindowSnapshot) -> Vec<DiffField>;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compile-time guard: each strategy trait must remain object-safe
    /// so the engine can hold them as `Box<dyn Trait>`. If any of
    /// these `dyn` references stops compiling, an unintended
    /// non-object-safe change has been introduced (e.g. a generic
    /// method, a `Self` return type, or an associated constant
    /// lacking a default).
    #[test]
    fn traits_are_object_safe() {
        fn assert_object_safe<T: ?Sized>() {}
        assert_object_safe::<dyn AlertPolicy>();
        assert_object_safe::<dyn HintScorer>();
        assert_object_safe::<dyn SnapshotDiff>();
    }

    #[test]
    fn alert_history_starts_empty() {
        let h = AlertHistory::new();
        assert!(h.fingerprints.is_empty());
    }

    #[test]
    fn a_dip_that_stays_above_high_clear_keeps_the_dwell() {
        let mut history = AlertHistory::new();
        history.record_active("a", 19.0, 1, 2);
        history.record_active("a", 19.0, 2, 2);
        assert!(history.is_held("a", 19.5, 2));

        history.clear_inactive(19.5, |_| false);
        let state = history.get("a").expect("tracked");
        assert_eq!((state.dwell_ticks(), state.is_cleared()), (2, false));
        assert_eq!(state.fired_at_ms(), 2, "fired when min-dwell was met");

        history.clear_inactive(19.0, |_| false);
        let state = history.get("a").expect("still tracked");
        assert_eq!((state.dwell_ticks(), state.is_cleared()), (0, true));
        assert!(!history.is_held("a", 19.5, 2));
    }

    #[test]
    fn an_active_alert_is_never_cleared() {
        let mut history = AlertHistory::new();
        history.record_active("a", 19.0, 1, 1);
        history.clear_inactive(0.0, |fingerprint| fingerprint == "a");
        assert_eq!(history.get("a").expect("tracked").dwell_ticks(), 1);
    }

    #[test]
    fn diff_field_partial_eq_is_structural() {
        let a = DiffField::SkillAdded("skill://demo".into());
        let b = DiffField::SkillAdded("skill://demo".into());
        let c = DiffField::SkillAdded("skill://other".into());
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
