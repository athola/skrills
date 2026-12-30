//! Default alert policy for the cold-window engine.
//!
//! Implements [`AlertPolicy`] via [`LayeredAlertPolicy`]. Combines:
//!
//! - **4-tier classification** (Warning / Caution / Advisory / Status)
//!   from FAA AC 25.1322-1 cockpit CAS via the war-room TRIZ bridge.
//! - **Min-dwell timer**: a condition must hold for `min_dwell_ticks`
//!   consecutive ticks before the alert fires; eliminates fleeting
//!   alarms (per ISA-18.2 alarm management).
//! - **Hysteresis bands**: each alert carries `(low, low_clear, high,
//!   high_clear)`; re-arming requires re-crossing the matching
//!   `*_clear` value (tracked in [`AlertHistory`] state).
//! - **Hard kill-switch**: crossing 100% of the user-configured
//!   budget fires a `Warning` and signals the rest of the system to
//!   refuse mutating operations.
//!
//! Token thresholds (research-backed):
//!
//! - 20K total → `Advisory` (Anthropic API quadratic inflection per
//!   the Feb 2026 HN "Expensively Quadratic" analysis).
//! - 50K total → `Caution` (Willison "too many MCPs" overhead range).
//! - 80% of budget → `Warning`.
//! - 100% of budget → `Warning` and kill-switch.

use std::collections::VecDeque;

use skrills_snapshot::{
    Alert, AlertBand, BudgetCeiling, Fingerprint, Severity, TokenTotal, WindowSnapshot,
};

use super::traits::{AlertHistory, AlertPolicy, AlertState};

/// Minimum dwell ticks before an alert fires (kills fleeting alarms).
pub const DEFAULT_MIN_DWELL_TICKS: u32 = 2;

/// Token total threshold for `Advisory` tier (quadratic inflection).
pub const TOKEN_ADVISORY_THRESHOLD: u64 = 20_000;

/// Token total threshold for `Caution` tier (MCP-overhead range).
pub const TOKEN_CAUTION_THRESHOLD: u64 = 50_000;

/// Fraction of budget at which a `Warning` fires (soft warning).
pub const WARNING_BUDGET_FRACTION: f64 = 0.80;

/// Hysteresis clear-band ratio: re-arm when value drops to this
/// fraction of the firing threshold.
pub const HYSTERESIS_CLEAR_RATIO: f64 = 0.95;

/// Number of samples a [`BaselineWindow`] needs before it leaves
/// warm-up. [`LayeredAlertPolicy`] does not use the baseline; see
/// [`BaselineWindow`] for why.
/// Sized for ~1 minute of activity at 1 Hz tick, small enough for
/// responsive adaptation, large enough that early jitter does not
/// dominate the sample mean. Spec § 4.3 (rolling baseline).
pub const MIN_BASELINE_SAMPLES: usize = 60;

/// Hard cap on the rolling baseline window. Spec § 4.3 names "5
/// minutes" as the target window; at the slowest cadence (8 s tick)
/// that is ~37 samples, at the fastest cadence (500 ms tick) it is
/// 600 samples. We pick 600 as the upper bound so the window never
/// grows unbounded.
pub const MAX_BASELINE_SAMPLES: usize = 600;

/// Sigma multiplier for an **Advisory**-level spike over a
/// [`BaselineWindow`]. Not applied by [`LayeredAlertPolicy`].
pub const ADVISORY_SIGMA_K: f64 = 2.0;

/// Sigma multiplier for a **Caution**-level spike over a
/// [`BaselineWindow`]. Not applied by [`LayeredAlertPolicy`].
pub const CAUTION_SIGMA_K: f64 = 3.0;

/// Sigma multiplier for a **Warning**-level spike over a
/// [`BaselineWindow`]. Not applied by [`LayeredAlertPolicy`]; the
/// warning threshold is anchored at 80 % of the budget ceiling.
pub const WARNING_SIGMA_K: f64 = 4.0;

/// Validation failure when constructing or mutating a
/// [`LayeredAlertPolicy`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PolicyError {
    /// Tier ordering violated:
    /// `advisory_threshold < caution_threshold < budget_ceiling`.
    MisorderedTiers,
    /// `min_dwell_ticks` was zero (would render dwell semantics
    /// vacuous, every observation would fire immediately).
    ZeroDwell,
}

impl core::fmt::Display for PolicyError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::MisorderedTiers => write!(
                f,
                "LayeredAlertPolicy: tiers must satisfy advisory < caution < budget_ceiling"
            ),
            Self::ZeroDwell => write!(f, "LayeredAlertPolicy: min_dwell_ticks must be >= 1"),
        }
    }
}

impl std::error::Error for PolicyError {}

/// Rolling baseline window of token-total samples.
///
/// A bounded sample window with mean and sample-stddev computed on
/// demand; the cost is `O(N)` with `N` ≤ [`MAX_BASELINE_SAMPLES`].
///
/// [`LayeredAlertPolicy`] no longer feeds or reads it. Raising the
/// tier thresholds to `mean + k·σ` suppressed the Advisory and
/// Caution alerts for any steadily growing token total (the current
/// value of a linear ramp sits about 1.73σ above the window mean), so
/// the static thresholds now always gate. The type stays public for
/// a future spike detector that adds alerts rather than hiding them.
#[derive(Debug)]
pub struct BaselineWindow {
    samples: VecDeque<u64>,
    capacity: usize,
}

impl Default for BaselineWindow {
    /// Same as [`BaselineWindow::new`]: a derived default had capacity 0.
    fn default() -> Self {
        Self::new()
    }
}

impl BaselineWindow {
    /// Construct with the spec default capacity ([`MAX_BASELINE_SAMPLES`]).
    pub fn new() -> Self {
        Self::with_capacity(MAX_BASELINE_SAMPLES)
    }

    /// Construct with a user-supplied capacity (clamped to
    /// `[MIN_BASELINE_SAMPLES, MAX_BASELINE_SAMPLES]`).
    pub fn with_capacity(capacity: usize) -> Self {
        let capacity = capacity.clamp(MIN_BASELINE_SAMPLES, MAX_BASELINE_SAMPLES);
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    /// Append a sample, evicting the oldest if at capacity.
    pub fn push(&mut self, sample: u64) {
        if self.samples.len() >= self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    /// Number of samples currently in the window.
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// True when the window holds no samples.
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// True when the window has not yet reached
    /// [`MIN_BASELINE_SAMPLES`]: adaptive thresholds disabled.
    pub fn pre_warmup(&self) -> bool {
        self.samples.len() < MIN_BASELINE_SAMPLES
    }

    /// Sample mean. `0.0` when the window is empty.
    pub fn mean(&self) -> f64 {
        if self.samples.is_empty() {
            return 0.0;
        }
        let sum: f64 = self.samples.iter().map(|&s| s as f64).sum();
        sum / self.samples.len() as f64
    }

    /// Sample standard deviation (Bessel-corrected). `0.0` for n ≤ 1.
    pub fn stddev(&self) -> f64 {
        let n = self.samples.len();
        if n <= 1 {
            return 0.0;
        }
        let mean = self.mean();
        let var: f64 = self
            .samples
            .iter()
            .map(|&s| {
                let d = s as f64 - mean;
                d * d
            })
            .sum::<f64>()
            / (n - 1) as f64;
        var.sqrt()
    }
}

/// Layered alert policy with hysteresis, min-dwell, 4-tier severity,
/// and fixed absolute tier thresholds.
///
/// All configuration knobs are crate-private and reachable only
/// through the validating builders. Builders return
/// `Result<Self, PolicyError>` so callers cannot construct an
/// inconsistent policy. The legacy non-fallible builders are
/// preserved as wrappers that `panic!` on invalid input, these are
/// used in tests and in code paths where the inputs are static
/// constants known to be valid; mark them with `expect` rather than
/// silently swallowing errors.
#[derive(Debug, Clone)]
pub struct LayeredAlertPolicy {
    /// Hard token budget ceiling. Crossing this fires a `Warning`
    /// and triggers the kill-switch (the engine refuses subsequent
    /// mutating operations until the user master-acks or raises
    /// the budget).
    pub(crate) budget_ceiling: BudgetCeiling,
    /// How many consecutive ticks the underlying condition must
    /// hold before the alert fires.
    pub(crate) min_dwell_ticks: u32,
    /// Threshold for the `Advisory` tier (default 20K).
    pub(crate) advisory_threshold: u64,
    /// Threshold for the `Caution` tier (default 50K).
    pub(crate) caution_threshold: u64,
}

impl LayeredAlertPolicy {
    /// Construct with spec defaults, scaling the lower tiers down when
    /// the ceiling would otherwise sit at or below them;
    /// `budget_ceiling` is required (no sensible default,
    /// user-configured per `--alert-budget`).
    ///
    /// Static 20K/50K tiers above a 10K budget engaged the kill-switch
    /// before Advisory or Caution could fire, and made every validating
    /// builder fail. When `budget_ceiling` is at or below the caution
    /// threshold, Advisory moves to 20% and Caution to 50% of the
    /// ceiling (the default ratios against a 100K budget), which
    /// satisfies [`Self::validate`] for any ceiling of 3 or more; on a
    /// tiny ceiling Advisory is at least 1 token and Caution at least one
    /// above it. Ceilings of 0 to 2 cannot hold ordered tiers; the caller
    /// should reject them.
    pub fn new(budget_ceiling: BudgetCeiling) -> Self {
        let ceiling = budget_ceiling.get();
        let mut policy = Self {
            budget_ceiling,
            min_dwell_ticks: DEFAULT_MIN_DWELL_TICKS,
            advisory_threshold: TOKEN_ADVISORY_THRESHOLD,
            caution_threshold: TOKEN_CAUTION_THRESHOLD,
        };
        if ceiling <= policy.caution_threshold {
            policy.advisory_threshold = (ceiling / 5).max(1);
            policy.caution_threshold = (ceiling / 2).max(policy.advisory_threshold + 1);
        }
        policy
    }

    /// Same as [`Self::new`]; kept for existing callers.
    #[must_use]
    pub fn for_budget(budget_ceiling: BudgetCeiling) -> Self {
        Self::new(budget_ceiling)
    }

    /// Validate the current configuration and return self on success.
    /// Tier ordering must satisfy `advisory < caution < budget` and
    /// `min_dwell >= 1`. Spec § 5.3.
    pub fn validate(self) -> Result<Self, PolicyError> {
        if self.min_dwell_ticks == 0 {
            return Err(PolicyError::ZeroDwell);
        }
        if self.advisory_threshold >= self.caution_threshold
            || self.caution_threshold >= self.budget_ceiling.get()
        {
            return Err(PolicyError::MisorderedTiers);
        }
        Ok(self)
    }

    /// Builder: override min-dwell timer. Validates ordering before
    /// returning the new policy. Use [`LayeredAlertPolicy::with_min_dwell`]
    /// for the legacy infallible variant (panics on invalid input).
    pub fn try_with_min_dwell(mut self, ticks: u32) -> Result<Self, PolicyError> {
        self.min_dwell_ticks = ticks;
        self.validate()
    }

    /// Builder: override the advisory threshold (validating). See
    /// [`Self::try_with_min_dwell`].
    pub fn try_with_advisory_threshold(mut self, t: u64) -> Result<Self, PolicyError> {
        self.advisory_threshold = t;
        self.validate()
    }

    /// Builder: override the caution threshold (validating). See
    /// [`Self::try_with_min_dwell`].
    pub fn try_with_caution_threshold(mut self, t: u64) -> Result<Self, PolicyError> {
        self.caution_threshold = t;
        self.validate()
    }

    /// Override min-dwell timer. Panics on `ticks == 0`.
    pub fn with_min_dwell(self, ticks: u32) -> Self {
        self.try_with_min_dwell(ticks)
            .unwrap_or_else(|e| panic!("{e}"))
    }

    /// Override the advisory threshold. Panics on tier-ordering violation.
    pub fn with_advisory_threshold(self, t: u64) -> Self {
        self.try_with_advisory_threshold(t)
            .unwrap_or_else(|e| panic!("{e}"))
    }

    /// Override the caution threshold. Panics on tier-ordering violation.
    pub fn with_caution_threshold(self, t: u64) -> Self {
        self.try_with_caution_threshold(t)
            .unwrap_or_else(|e| panic!("{e}"))
    }

    /// Read-only accessor for the hard budget ceiling.
    pub fn budget_ceiling(&self) -> BudgetCeiling {
        self.budget_ceiling
    }

    /// Read-only accessor for the configured min-dwell.
    pub fn min_dwell_ticks(&self) -> u32 {
        self.min_dwell_ticks
    }

    /// Read-only accessor for the static advisory threshold.
    pub fn advisory_threshold(&self) -> u64 {
        self.advisory_threshold
    }

    /// Read-only accessor for the static caution threshold.
    pub fn caution_threshold(&self) -> u64 {
        self.caution_threshold
    }

    /// Returns `true` if the current token total has breached the
    /// hard kill-switch threshold (≥100% of budget).
    pub fn kill_switch_engaged(&self, token_total: TokenTotal) -> bool {
        self.budget_ceiling.is_reached_by(token_total)
    }

    /// Build a one-sided high-band with the standard hysteresis-clear
    /// ratio. Static thresholds are validated by construction so `expect`
    /// is safe.
    fn band_for(high: f64) -> AlertBand {
        AlertBand::new(0.0, 0.0, high, high * HYSTERESIS_CLEAR_RATIO)
            .expect("static thresholds are valid (non-NaN, ordered)")
    }

    /// Every tier whose threshold the current token total has breached,
    /// returned low-severity-first as `(severity, fingerprint, band)`.
    ///
    /// The tiers are nested thresholds on a single signal (token total),
    /// so a higher tier does **not** suppress the lower tiers it subsumes:
    /// at 90K the total is simultaneously past the advisory (20K), caution
    /// (50K), and 80%-budget warning bands, so all three are active at
    /// once. The caller runs each through its own dwell/hysteresis gate and
    /// emits all that fire, so the surface shows concurrent alerts rather
    /// than a single collapsed row. Returns an empty vec below the lowest
    /// tier.
    ///
    /// A tier that has fired stays active while the total sits above its
    /// remembered `high_clear`, so a dip into the hysteresis zone does
    /// not drop the alert for one tick and re-raise it on the next.
    fn active_tiers(
        &self,
        token_total: TokenTotal,
        history: &AlertHistory,
    ) -> Vec<(Severity, &'static str, AlertBand)> {
        let total = token_total.get();
        let held = |severity: Severity| {
            history
                .fingerprints
                .get(Self::fingerprint_for(severity))
                .is_some_and(|e| {
                    !e.cleared
                        && e.dwell_ticks >= self.min_dwell_ticks
                        && e.last_high_clear.is_some_and(|hc| total as f64 > hc)
                })
        };
        let budget = self.budget_ceiling.get() as f64;
        let warning_threshold = budget * WARNING_BUDGET_FRACTION;
        // The tier thresholds are absolute token totals and always
        // gate. A rolling baseline must never raise them: on a steadily
        // growing total that hid the Advisory and Caution alerts
        // although the total was past both (IN-19).
        let advisory = self.advisory_threshold;
        let caution = self.caution_threshold;
        let mut tiers = Vec::new();

        // Advisory at quadratic inflection.
        if total >= advisory || held(Severity::Advisory) {
            tiers.push((
                Severity::Advisory,
                Self::fingerprint_for(Severity::Advisory),
                Self::band_for(advisory as f64),
            ));
        }
        // Caution at MCP-overhead range.
        if total >= caution || held(Severity::Caution) {
            tiers.push((
                Severity::Caution,
                Self::fingerprint_for(Severity::Caution),
                Self::band_for(caution as f64),
            ));
        }
        // Soft warning at 80% of budget; at or above the hard ceiling the
        // same Warning tier anchors its band at the ceiling so the re-arm
        // boundary matches 100% (the kill-switch itself is engaged by the
        // engine via `kill_switch_engaged`).
        if (total as f64) >= warning_threshold || held(Severity::Warning) {
            let high = if self.kill_switch_engaged(token_total) {
                budget
            } else {
                warning_threshold
            };
            tiers.push((
                Severity::Warning,
                Self::fingerprint_for(Severity::Warning),
                Self::band_for(high),
            ));
        }

        tiers
    }

    fn title_for(severity: Severity) -> &'static str {
        match severity {
            Severity::Warning => "Token budget breach",
            Severity::Caution => "Token use entering MCP-overhead range",
            Severity::Advisory => "Token use approaching quadratic-cost inflection",
            Severity::Status => "Token status",
        }
    }

    fn fingerprint_for(severity: Severity) -> &'static str {
        match severity {
            Severity::Warning => "token-budget-warning",
            Severity::Caution => "token-budget-caution",
            Severity::Advisory => "token-budget-advisory",
            Severity::Status => "token-budget-status",
        }
    }
}

impl AlertPolicy for LayeredAlertPolicy {
    fn budget_ceiling(&self) -> Option<BudgetCeiling> {
        Some(self.budget_ceiling)
    }

    fn evaluate(
        &self,
        _prev: &WindowSnapshot,
        curr: &WindowSnapshot,
        history: &mut AlertHistory,
    ) -> Vec<Alert> {
        let mut alerts = Vec::new();
        let total = curr.token_ledger.total;

        // Every tier the signal currently breaches; nested thresholds
        // on one signal stay concurrently active (see `active_tiers`).
        let active = self.active_tiers(total, history);
        let active_fingerprints: std::collections::HashSet<&'static str> =
            active.iter().map(|(_, fp, _)| *fp).collect();

        // Hysteresis enforcement (re-arm gate, spec § 3.4):
        // any tracked fingerprint whose condition is no longer
        // active is checked against its remembered `high_clear`. The
        // signal must drop to or below `high_clear` for the alarm to be
        // considered *truly* cleared (dwell reset and `cleared` flag
        // set). A brief dip into the hysteresis zone, signal in
        // `(high_clear, high)`, is *not* a clear: the alarm event
        // persists, dwell is preserved, and re-arm is unnecessary
        // because the alarm never actually disengaged.
        //
        // Without this, an oscillating signal that bounces between
        // `high` and just-above-`high_clear` would alternately reset
        // and re-accumulate dwell, defeating both min-dwell and
        // hysteresis. With it, a true clear requires re-crossing the
        // `high_clear` boundary (matches FAA AC 25.1322-1 § 5.3
        // dwell semantics and ISA-18.2 alarm management). Each tier is
        // gated independently so a lower tier never clears just because
        // a higher one activated.
        let signal = total.get() as f64;
        for (fp, entry) in history.fingerprints.iter_mut() {
            if !active_fingerprints.contains(fp.as_str()) {
                let truly_cleared = entry.last_high_clear.map(|hc| signal <= hc).unwrap_or(true);
                if truly_cleared {
                    entry.dwell_ticks = 0;
                    entry.cleared = true;
                }
                // else: keep dwell and cleared=false; signal is
                // still inside the hysteresis zone, alarm remains
                // logically active.
            }
        }

        // Each active tier accrues dwell on every tick its condition
        // holds and fires once min-dwell is met; emitting all of them
        // surfaces the full escalation concurrently rather than only the
        // highest tier.
        for (severity, fingerprint, band) in active {
            // Increment dwell on every tick where the condition holds,
            // regardless of whether the alert ultimately fires. This
            // is what lets min_dwell > 1 actually fire.
            let entry = history
                .fingerprints
                .entry(Fingerprint::from(fingerprint))
                .or_insert(AlertState {
                    fired_at_ms: curr.timestamp_ms,
                    dwell_ticks: 0,
                    cleared: false,
                    last_high_clear: None,
                });
            entry.dwell_ticks = entry.dwell_ticks.saturating_add(1);
            entry.cleared = false;
            // Remember the band's `high_clear` so subsequent ticks
            // can decide whether a non-active signal counts as a true
            // clear (re-arm gate, spec § 3.4).
            entry.last_high_clear = Some(band.high_clear());
            let dwell_ticks = entry.dwell_ticks;

            // The first firing since a true clear (dwell resets only
            // then) records when the alert started.
            if dwell_ticks == self.min_dwell_ticks {
                entry.fired_at_ms = curr.timestamp_ms;
            }
            let fired_at_ms = entry.fired_at_ms;

            // Min-dwell: condition must persist before firing.
            if dwell_ticks >= self.min_dwell_ticks {
                alerts.push(Alert {
                    fingerprint: fingerprint.into(),
                    severity,
                    title: Self::title_for(severity).to_string(),
                    message: format!(
                        "Token total: {} (ceiling: {}, advisory: {}, caution: {}).",
                        curr.token_ledger.total,
                        self.budget_ceiling,
                        self.advisory_threshold,
                        self.caution_threshold,
                    ),
                    band: Some(band),
                    fired_at_ms,
                    dwell_ticks,
                });
            }
        }

        alerts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use skrills_test_utils::cold_window_fixtures::WindowSnapshotBuilder;

    use crate::cold_window::traits::AlertState;

    fn snapshot_with_tokens(total: u64) -> WindowSnapshot {
        WindowSnapshotBuilder::empty().with_total(total).build()
    }

    fn history_with_dwell(fingerprint: &str, dwell: u32) -> AlertHistory {
        let mut h = AlertHistory::new();
        h.fingerprints.insert(
            fingerprint.into(),
            AlertState {
                fired_at_ms: 0,
                dwell_ticks: dwell,
                cleared: false,
                last_high_clear: None,
            },
        );
        h
    }

    #[test]
    fn below_advisory_emits_no_alert() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let prev = snapshot_with_tokens(0);
        let curr = snapshot_with_tokens(10_000);
        let alerts = policy.evaluate(&prev, &curr, &mut AlertHistory::new());
        assert!(alerts.is_empty());
    }

    #[test]
    fn advisory_threshold_with_insufficient_dwell_emits_no_alert() {
        // First-tick observation: dwell becomes 1, less than default min 2.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let prev = snapshot_with_tokens(10_000);
        let curr = snapshot_with_tokens(25_000);
        let alerts = policy.evaluate(&prev, &curr, &mut AlertHistory::new());
        assert!(alerts.is_empty());
    }

    #[test]
    fn advisory_threshold_with_sufficient_dwell_fires() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let prev = snapshot_with_tokens(20_000);
        let curr = snapshot_with_tokens(25_000);
        let mut history = history_with_dwell("token-budget-advisory", 1);
        let alerts = policy.evaluate(&prev, &curr, &mut history);
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0].severity, Severity::Advisory));
    }

    #[test]
    fn caution_threshold_classifies_as_caution() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(200_000));
        let curr = snapshot_with_tokens(60_000);
        let mut history = history_with_dwell("token-budget-caution", 1);
        let alerts = policy.evaluate(&snapshot_with_tokens(50_000), &curr, &mut history);
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0].severity, Severity::Caution));
    }

    #[test]
    fn warning_at_eighty_percent_of_budget() {
        // budget = 100K → warning threshold = 80K
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let curr = snapshot_with_tokens(85_000);
        let mut history = history_with_dwell("token-budget-warning", 1);
        let alerts = policy.evaluate(&snapshot_with_tokens(70_000), &curr, &mut history);
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0].severity, Severity::Warning));
    }

    #[test]
    fn warning_at_one_hundred_percent_engages_kill_switch() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let curr = snapshot_with_tokens(100_000);
        let mut history = history_with_dwell("token-budget-warning", 1);
        let alerts = policy.evaluate(&snapshot_with_tokens(95_000), &curr, &mut history);
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0].severity, Severity::Warning));
        assert!(policy.kill_switch_engaged(curr.token_ledger.total));
    }

    #[test]
    fn kill_switch_inactive_below_ceiling() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        assert!(!policy.kill_switch_engaged(TokenTotal::new(99_999)));
        assert!(policy.kill_switch_engaged(TokenTotal::new(100_000)));
        assert!(policy.kill_switch_engaged(TokenTotal::new(150_000)));
    }

    #[test]
    fn min_dwell_override_changes_firing_threshold() {
        // min_dwell=1 → fires immediately on first observation
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let prev = snapshot_with_tokens(10_000);
        let curr = snapshot_with_tokens(25_000);
        let alerts = policy.evaluate(&prev, &curr, &mut AlertHistory::new());
        assert_eq!(alerts.len(), 1);
    }

    #[test]
    fn alert_carries_hysteresis_band() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let curr = snapshot_with_tokens(25_000);
        let alerts = policy.evaluate(&snapshot_with_tokens(0), &curr, &mut AlertHistory::new());
        let band = alerts[0].band.expect("band present");
        // Advisory threshold 20K, clear ratio 0.95 → high_clear = 19K
        assert_eq!(band.high(), 20_000.0);
        assert!((band.high_clear() - 19_000.0).abs() < 1e-9);
    }

    #[test]
    fn alert_dwell_increments_with_history() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let curr = snapshot_with_tokens(25_000);
        let mut history = history_with_dwell("token-budget-advisory", 5);
        let alerts = policy.evaluate(&snapshot_with_tokens(20_000), &curr, &mut history);
        assert_eq!(alerts[0].dwell_ticks, 6);
    }

    #[test]
    fn budget_tiers_fire_concurrently_not_exclusively() {
        // The tiers are nested thresholds on one signal (token total), so a
        // higher tier does NOT suppress the lower tiers it subsumes. At 80K
        // with budget 100K the total is past advisory (20K), caution (50K),
        // and the 80% warning band (80K) at once, so all three alerts must
        // populate concurrently and the pane shows the full escalation, not
        // a single collapsed row.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let curr = snapshot_with_tokens(80_000);
        let alerts = policy.evaluate(&snapshot_with_tokens(0), &curr, &mut AlertHistory::new());
        let sevs: std::collections::HashSet<_> = alerts.iter().map(|a| a.severity).collect();
        assert_eq!(alerts.len(), 3, "all three breached tiers fire at once");
        assert!(sevs.contains(&Severity::Warning));
        assert!(sevs.contains(&Severity::Caution));
        assert!(sevs.contains(&Severity::Advisory));
    }

    #[test]
    fn concurrent_tiers_all_fire_when_total_breaches_each_threshold() {
        // At 90K (budget 100K) the total is simultaneously past every lower
        // tier; with min_dwell=1 each fires on first observation.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let curr = snapshot_with_tokens(90_000);
        let alerts = policy.evaluate(&snapshot_with_tokens(0), &curr, &mut AlertHistory::new());
        let sevs: std::collections::HashSet<_> = alerts.iter().map(|a| a.severity).collect();
        assert_eq!(
            sevs,
            [Severity::Advisory, Severity::Caution, Severity::Warning]
                .into_iter()
                .collect()
        );
    }

    #[test]
    fn lower_tiers_persist_as_total_climbs_into_higher_tiers() {
        // As the meter climbs the pane must accumulate alerts -- A, then
        // A+C, then A+C+W -- rather than replacing the prior tier. This is
        // the on-screen "multiple concurrent alerts" the surface promises.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let mut history = AlertHistory::new();
        let sev = |a: &[Alert]| {
            a.iter()
                .map(|x| x.severity)
                .collect::<std::collections::HashSet<_>>()
        };
        let a1 = policy.evaluate(
            &snapshot_with_tokens(0),
            &snapshot_with_tokens(30_000),
            &mut history,
        );
        assert_eq!(sev(&a1), [Severity::Advisory].into_iter().collect());
        let a2 = policy.evaluate(
            &snapshot_with_tokens(30_000),
            &snapshot_with_tokens(60_000),
            &mut history,
        );
        assert_eq!(
            sev(&a2),
            [Severity::Advisory, Severity::Caution]
                .into_iter()
                .collect()
        );
        let a3 = policy.evaluate(
            &snapshot_with_tokens(60_000),
            &snapshot_with_tokens(90_000),
            &mut history,
        );
        assert_eq!(
            sev(&a3),
            [Severity::Advisory, Severity::Caution, Severity::Warning]
                .into_iter()
                .collect()
        );
    }

    // ---------- high_clear re-arm gate (spec § 3.4) ----------

    #[test]
    fn b6_signal_dipping_into_hysteresis_zone_does_not_clear() {
        // Spec § 3.4: a brief dip into (high_clear, high) is *not*
        // a true clear. The alarm event persists, dwell is preserved,
        // and the alarm continues to fire on the next high crossing.
        // Default advisory: high=20_000, high_clear=19_000.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(2);
        let mut history = AlertHistory::new();

        // Tick 1: 22K → classify as advisory, dwell=1 (no fire yet).
        let _ = policy.evaluate(
            &snapshot_with_tokens(0),
            &snapshot_with_tokens(22_000),
            &mut history,
        );
        // Tick 2: 22K → dwell=2 → fires.
        let alerts = policy.evaluate(
            &snapshot_with_tokens(22_000),
            &snapshot_with_tokens(22_000),
            &mut history,
        );
        assert_eq!(alerts.len(), 1);

        // Tick 3: 19_500 (just-above high_clear of 19_000): below the
        // firing threshold but above high_clear, so the fired alarm holds:
        // it is still reported and dwell is preserved (hysteresis gate).
        let alerts = policy.evaluate(
            &snapshot_with_tokens(22_000),
            &snapshot_with_tokens(19_500),
            &mut history,
        );
        assert_eq!(
            alerts.len(),
            1,
            "a fired alarm must stay active inside the hysteresis zone"
        );
        let entry = history
            .fingerprints
            .get("token-budget-advisory")
            .expect("advisory tracked");
        assert!(
            entry.dwell_ticks > 0,
            "dwell must persist on dip into hysteresis zone, got {}",
            entry.dwell_ticks
        );

        // Tick 4: 22K again → dwell increments → fires immediately.
        let alerts = policy.evaluate(
            &snapshot_with_tokens(19_500),
            &snapshot_with_tokens(22_000),
            &mut history,
        );
        assert_eq!(
            alerts.len(),
            1,
            "alarm should re-fire after dip-into-hysteresis (no true clear)"
        );
    }

    #[test]
    fn b6_signal_below_high_clear_truly_clears() {
        // Spec § 3.4: a drop to or below high_clear is a true
        // clear, dwell resets and the alarm must re-accumulate
        // min_dwell ticks before firing again.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(2);
        let mut history = AlertHistory::new();

        // Build dwell to firing.
        let _ = policy.evaluate(
            &snapshot_with_tokens(0),
            &snapshot_with_tokens(22_000),
            &mut history,
        );
        let alerts = policy.evaluate(
            &snapshot_with_tokens(22_000),
            &snapshot_with_tokens(22_000),
            &mut history,
        );
        assert_eq!(alerts.len(), 1);

        // Tick: 18K (below high_clear of 19K) → true clear.
        let _ = policy.evaluate(
            &snapshot_with_tokens(22_000),
            &snapshot_with_tokens(18_000),
            &mut history,
        );
        let entry = history
            .fingerprints
            .get("token-budget-advisory")
            .expect("advisory tracked");
        assert_eq!(
            entry.dwell_ticks, 0,
            "dwell must reset on true clear (signal <= high_clear)"
        );
        assert!(entry.cleared, "cleared flag must be set on true clear");

        // Re-arm requires re-accumulating min_dwell. 22K once → dwell=1, no fire.
        let alerts = policy.evaluate(
            &snapshot_with_tokens(18_000),
            &snapshot_with_tokens(22_000),
            &mut history,
        );
        assert!(
            alerts.is_empty(),
            "single tick at 22K post-clear should not fire (dwell=1 < min_dwell=2)"
        );
    }

    #[test]
    fn b6_alert_state_tracks_high_clear_after_first_fire() {
        // After firing, the state must remember the band's high_clear
        // so subsequent ticks can apply the hysteresis gate correctly.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let mut history = AlertHistory::new();
        let _ = policy.evaluate(
            &snapshot_with_tokens(0),
            &snapshot_with_tokens(22_000),
            &mut history,
        );
        let entry = history
            .fingerprints
            .get("token-budget-advisory")
            .expect("advisory tracked");
        let high_clear = entry.last_high_clear.expect("high_clear remembered");
        assert!(
            (high_clear - 19_000.0).abs() < 1e-9,
            "expected high_clear=19000 (=20000*0.95), got {high_clear}"
        );
    }

    #[test]
    fn configurable_thresholds_override_defaults() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(1_000_000))
            .with_advisory_threshold(5_000)
            .with_caution_threshold(15_000)
            .with_min_dwell(1);
        let curr = snapshot_with_tokens(7_000);
        let alerts = policy.evaluate(&snapshot_with_tokens(0), &curr, &mut AlertHistory::new());
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0].severity, Severity::Advisory));
    }

    // ---------- Rolling baseline ----------

    #[test]
    fn static_advisory_threshold_fires_on_first_breach() {
        // The policy keeps no baseline; the static advisory threshold
        // (20K) gates from the very first tick.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let alerts = policy.evaluate(
            &snapshot_with_tokens(0),
            &snapshot_with_tokens(25_000),
            &mut AlertHistory::new(),
        );
        assert_eq!(alerts.len(), 1);
        assert!(matches!(alerts[0].severity, Severity::Advisory));
    }

    #[test]
    fn for_budget_keeps_defaults_above_caution_and_scales_below() {
        let p = LayeredAlertPolicy::for_budget(BudgetCeiling::new(100_000));
        assert_eq!(p.advisory_threshold(), TOKEN_ADVISORY_THRESHOLD);
        assert_eq!(p.caution_threshold(), TOKEN_CAUTION_THRESHOLD);

        for budget in [3, 4, 10, 10_000, TOKEN_CAUTION_THRESHOLD] {
            let p = LayeredAlertPolicy::for_budget(BudgetCeiling::new(budget));
            assert!(
                p.clone().validate().is_ok(),
                "budget {budget}: {} / {} / {}",
                p.advisory_threshold(),
                p.caution_threshold(),
                p.budget_ceiling()
            );
        }
        let p = LayeredAlertPolicy::for_budget(BudgetCeiling::new(10_000));
        assert_eq!(p.advisory_threshold(), 2_000);
        assert_eq!(p.caution_threshold(), 5_000);
    }

    #[test]
    fn noisy_high_workload_does_not_raise_the_advisory_threshold() {
        // A noisy stream averaging 25K (sigma ~2K) used to lift the
        // advisory floor to ~29K. The thresholds are absolute: 21K is
        // past 20K and must fire regardless of history.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(200_000)).with_min_dwell(1);
        let mut history = AlertHistory::new();
        for i in 0..MIN_BASELINE_SAMPLES {
            let total = if i % 2 == 0 { 23_000 } else { 27_000 };
            let _ = policy.evaluate(
                &snapshot_with_tokens(0),
                &snapshot_with_tokens(total),
                &mut history,
            );
        }
        let alerts = policy.evaluate(
            &snapshot_with_tokens(0),
            &snapshot_with_tokens(21_000),
            &mut history,
        );
        assert!(alerts.iter().any(|a| a.severity == Severity::Advisory));
    }

    #[test]
    fn steadily_growing_total_keeps_advisory_and_caution_alerts() {
        // IN-19: a linear ramp 30K -> 90K over 600 ticks sits ~1.73
        // sigma above its own window mean, under a mean + 2/3 sigma
        // floor, which silenced the advisory on 541 of 600 ticks.
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(1_000_000)).with_min_dwell(1);
        let mut history = AlertHistory::new();
        let mut missing_advisory = 0;
        let mut missing_caution = 0;
        for i in 0..600u64 {
            let total = 30_000 + i * 100;
            let alerts = policy.evaluate(
                &snapshot_with_tokens(0),
                &snapshot_with_tokens(total),
                &mut history,
            );
            if !alerts.iter().any(|a| a.severity == Severity::Advisory) {
                missing_advisory += 1;
            }
            if total >= TOKEN_CAUTION_THRESHOLD
                && !alerts.iter().any(|a| a.severity == Severity::Caution)
            {
                missing_caution += 1;
            }
        }
        assert_eq!(missing_advisory, 0, "advisory went missing");
        assert_eq!(missing_caution, 0, "caution went missing");
    }

    #[test]
    fn ni1_baseline_window_evicts_oldest_at_capacity() {
        let mut bw = BaselineWindow::with_capacity(MIN_BASELINE_SAMPLES);
        for i in 0..(MIN_BASELINE_SAMPLES + 50) {
            bw.push(i as u64);
        }
        assert_eq!(bw.len(), MIN_BASELINE_SAMPLES);
    }

    // ---------- Field privacy and builder validation ----------

    #[test]
    fn ni6_validate_rejects_misordered_tiers() {
        let mut p = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        p.advisory_threshold = 90_000;
        p.caution_threshold = 50_000;
        let err = p.validate().expect_err("misordered must fail");
        assert_eq!(err, PolicyError::MisorderedTiers);
    }

    #[test]
    fn ni6_validate_rejects_zero_dwell() {
        let mut p = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        p.min_dwell_ticks = 0;
        let err = p.validate().expect_err("zero dwell must fail");
        assert_eq!(err, PolicyError::ZeroDwell);
    }

    #[test]
    fn ni6_try_with_caution_below_advisory_returns_err() {
        let p = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let err = p
            .try_with_caution_threshold(10_000) // below default advisory 20K
            .expect_err("caution < advisory must fail");
        assert_eq!(err, PolicyError::MisorderedTiers);
    }

    #[test]
    fn ni6_try_with_advisory_above_caution_returns_err() {
        let p = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let err = p
            .try_with_advisory_threshold(60_000) // above default caution 50K
            .expect_err("advisory > caution must fail");
        assert_eq!(err, PolicyError::MisorderedTiers);
    }

    /// M289: the default window holds the spec default capacity.
    #[test]
    fn baseline_window_default_has_the_spec_capacity() {
        let mut w = BaselineWindow::default();
        for n in 0..5 {
            w.push(n);
        }
        assert_eq!(w.samples.len(), 5);
        assert_eq!(w.capacity, MAX_BASELINE_SAMPLES);
    }

    /// M290: a tiny ceiling never puts the advisory threshold at 0.
    #[test]
    fn tiny_ceilings_keep_advisory_above_zero_and_tiers_ordered() {
        for ceiling in [3, 4, 5] {
            let p = LayeredAlertPolicy::new(BudgetCeiling::new(ceiling));
            assert!(p.advisory_threshold() >= 1, "{ceiling}");
            assert!(p.clone().validate().is_ok(), "{ceiling}: {p:?}");
        }
        let alerts = LayeredAlertPolicy::new(BudgetCeiling::new(4))
            .with_min_dwell(1)
            .evaluate(
                &snapshot_with_tokens(0),
                &snapshot_with_tokens(0),
                &mut AlertHistory::new(),
            );
        assert!(alerts.is_empty(), "{alerts:?}");
    }

    /// M291: `fired_at_ms` is when the alert first fired, not the
    /// current tick.
    #[test]
    fn fired_at_ms_is_the_first_fire_time() {
        let policy = LayeredAlertPolicy::new(BudgetCeiling::new(100_000)).with_min_dwell(1);
        let mut history = AlertHistory::new();
        let at = |ms: u64| WindowSnapshot {
            timestamp_ms: ms,
            ..snapshot_with_tokens(22_000)
        };
        let first = policy.evaluate(&at(0), &at(1_000), &mut history);
        let later = policy.evaluate(&at(1_000), &at(9_000), &mut history);
        assert_eq!(first[0].fired_at_ms, 1_000);
        assert_eq!(later[0].fired_at_ms, 1_000);
    }

    #[test]
    fn new_with_ceiling_below_default_tiers_accepts_builders() {
        // The default 20K/50K tiers sit above a 10K ceiling; `new` must
        // still yield a policy the validating builders accept.
        let p = LayeredAlertPolicy::new(BudgetCeiling::new(10_000)).with_min_dwell(3);
        assert_eq!(p.min_dwell_ticks(), 3);
        assert!(p.advisory_threshold() < p.caution_threshold());
        assert!(p.caution_threshold() < p.budget_ceiling().get());
    }

    #[test]
    fn legacy_builder_panic_names_the_policy_error() {
        let p = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = p.with_advisory_threshold(60_000);
        }));
        let payload = r.expect_err("misordered tiers must panic");
        let msg = payload
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(msg.contains("advisory < caution < budget_ceiling"), "{msg}");
    }

    #[test]
    fn ni6_legacy_with_min_dwell_panics_on_zero() {
        let p = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = p.with_min_dwell(0);
        }));
        assert!(r.is_err(), "infallible builder must panic on invalid input");
    }

    #[test]
    fn ni6_accessors_round_trip_construction() {
        let p = LayeredAlertPolicy::new(BudgetCeiling::new(100_000));
        assert_eq!(p.budget_ceiling(), BudgetCeiling::new(100_000));
        assert_eq!(p.advisory_threshold(), TOKEN_ADVISORY_THRESHOLD);
        assert_eq!(p.caution_threshold(), TOKEN_CAUTION_THRESHOLD);
        assert_eq!(p.min_dwell_ticks(), DEFAULT_MIN_DWELL_TICKS);
    }
}
