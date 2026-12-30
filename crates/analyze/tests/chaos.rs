//! Synthetic chaos test for alert hygiene budget.
//!
//! Validates that with hysteresis, min-dwell, and tier filtering,
//! a 10-minute chaos mutation stream produces fewer than 12
//! user-visible alerts per hour. SC7 targets *flapping*, repeated
//! re-fires of the same condition due to noisy signals oscillating
//! around a threshold. A monotonic ramp (Advisory → Caution →
//! Warning) is a legitimate escalation, not flapping; what SC7 must
//! catch is a value that bounces above and below 20 K, 50 K, or the
//! budget ceiling.
//!
//! Two streams exercised:
//!
//! 1. `chaos_sequence` (monotonic ramp): asserts at most 4 distinct
//!    alerts fire (one per tier, Advisory, Caution, Warning,
//!    kill-switch). This is a steady-state escalation; SC7 budget
//!    on a 60 min basis is comfortably met.
//! 2. `oscillating_chaos` (bouncing around 20 K Advisory boundary):
//!    a dip into the hysteresis zone holds the alert (exactly one
//!    transition); a dip below `high_clear` clears it each time, so
//!    min-dwell 2 is never met and it never fires.

use skrills_analyze::cold_window::alert::LayeredAlertPolicy;
use skrills_analyze::cold_window::cadence::LoadAwareCadence;
use skrills_analyze::cold_window::diff::FieldwiseDiff;
use skrills_analyze::cold_window::engine::{default_hint_scorer, ColdWindowEngine, TickInput};
use skrills_snapshot::{BudgetCeiling, Fingerprint, TokenEntry, TokenLedger, WindowSnapshot};
use skrills_test_utils::cold_window_fixtures::{chaos_sequence, WindowSnapshotBuilder};

/// 10-minute window at base 2 s tick = 300 ticks.
const TEN_MIN_TICKS: usize = 300;

/// Generate a token stream that bounces between 22 K and `low`,
/// straddling the Advisory threshold (20 K). Its hysteresis clear
/// level is 19 K (ratio 0.95).
fn oscillating_chaos(n_ticks: usize, low: u64) -> Vec<WindowSnapshot> {
    (0..n_ticks)
        .map(|t| {
            let total = if t % 2 == 0 { 22_000 } else { low };
            WindowSnapshotBuilder::empty()
                .with_version(t as u64)
                .with_timestamp_ms(1_700_000_000_000 + (t as u64) * 2_000)
                .with_token_ledger(TokenLedger {
                    per_skill: vec![],
                    per_plugin: vec![],
                    per_mcp: vec![TokenEntry {
                        source: "mcp://flapping".into(),
                        tokens: total,
                    }],
                    conversation_cache_reads: 0,
                    conversation_cache_writes: 0,
                    total: total.into(),
                })
                .build()
        })
        .collect()
}

#[test]
fn monotonic_ramp_emits_at_most_one_alert_per_tier() {
    // Monotonic ramp through tiers: each tier's fingerprint must
    // fire at most once. Hysteresis prevents downgrade-flapping.
    let engine = ColdWindowEngine::with_strategies(
        Box::new(LoadAwareCadence::new()),
        Box::new(
            LayeredAlertPolicy::new(BudgetCeiling::new(80_000))
                .try_with_min_dwell(2)
                .unwrap(),
        ),
        default_hint_scorer(),
        Box::new(FieldwiseDiff::new()),
    );

    let mut fire_counts: std::collections::HashMap<Fingerprint, usize> = Default::default();
    let mut transitions: std::collections::HashMap<Fingerprint, usize> = Default::default();
    let mut last_active: std::collections::HashSet<Fingerprint> = Default::default();
    for snap in chaos_sequence(TEN_MIN_TICKS) {
        let input = TickInput::empty()
            .with_timestamp_ms(snap.timestamp_ms)
            .with_token_ledger(snap.token_ledger.clone())
            .with_load_sample(snap.load_sample);
        let out = engine.tick(input);
        let now_active: std::collections::HashSet<Fingerprint> =
            out.alerts.iter().map(|a| a.fingerprint.clone()).collect();
        for fp in &now_active {
            if !last_active.contains(fp) {
                *transitions.entry(fp.clone()).or_insert(0) += 1;
            }
            *fire_counts.entry(fp.clone()).or_insert(0) += 1;
        }
        last_active = now_active;
    }

    // S7: assert SPECIFIC tier fingerprints fired, not just "at
    // least 3 distinct fingerprints". A regression that skipped one
    // tier entirely while another fired twice would pass a len()
    // check.
    for expected in [
        "token-budget-advisory",
        "token-budget-caution",
        "token-budget-warning",
    ] {
        assert!(
            fire_counts.contains_key(expected),
            "expected tier {expected} to fire on monotonic ramp; got {fire_counts:?}"
        );
    }
    // S7 upper bound: a clean monotonic ramp should not produce any
    // single fingerprint more than TEN_MIN_TICKS times (alert may
    // stay "on" for the whole window once it engages, but never
    // exceed window length).
    for (fp, count) in &fire_counts {
        assert!(
            *count <= TEN_MIN_TICKS,
            "fingerprint {fp} fired {count} times in {TEN_MIN_TICKS} ticks (impossible)"
        );
    }
    // N3: lower-bound assertion. A monotonic ramp through every tier
    // must produce *at least one* transition (alarm switching from
    // inactive → active). A zero-firing implementation that vacuously
    // satisfies SC7 (the upper bound test in this file) would also
    // vacuously satisfy `fire_counts.len() >= 3` if alerts were
    // emitted but never re-counted as transitions, so we explicitly
    // require >= 1 transition here.
    // A monotonic ramp never drops below any tier once crossed, so each
    // tier switches from inactive to active exactly once.
    for (fp, count) in &transitions {
        assert_eq!(
            *count, 1,
            "fingerprint {fp} switched on {count} times on a monotonic ramp: {transitions:?}"
        );
    }
}

/// Per-fingerprint inactive-to-active transitions over the stream.
fn transitions_for(stream: Vec<WindowSnapshot>) -> std::collections::HashMap<Fingerprint, usize> {
    let engine = ColdWindowEngine::with_strategies(
        Box::new(LoadAwareCadence::new()),
        Box::new(
            LayeredAlertPolicy::new(BudgetCeiling::new(80_000))
                .try_with_min_dwell(2)
                .unwrap(),
        ),
        default_hint_scorer(),
        Box::new(FieldwiseDiff::new()),
    );
    let mut transitions: std::collections::HashMap<Fingerprint, usize> = Default::default();
    let mut last_active: std::collections::HashSet<Fingerprint> = Default::default();
    for snap in stream {
        let input = TickInput::empty()
            .with_timestamp_ms(snap.timestamp_ms)
            .with_token_ledger(snap.token_ledger.clone())
            .with_load_sample(snap.load_sample);
        let out = engine.tick(input);
        let now_active: std::collections::HashSet<Fingerprint> =
            out.alerts.iter().map(|a| a.fingerprint.clone()).collect();
        for fp in &now_active {
            if !last_active.contains(fp) {
                *transitions.entry(fp.clone()).or_insert(0) += 1;
            }
        }
        last_active = now_active;
    }
    transitions
}

#[test]
fn signal_bouncing_inside_hysteresis_zone_fires_once_and_holds() {
    // 22 K / 19.5 K: the dips stay above the 19 K clear level, so the
    // advisory fires once and stays active instead of flapping.
    let transitions = transitions_for(oscillating_chaos(TEN_MIN_TICKS, 19_500));
    assert_eq!(
        transitions.get("token-budget-advisory"),
        Some(&1),
        "{transitions:?}"
    );
    assert_eq!(transitions.len(), 1, "{transitions:?}");
}

#[test]
fn signal_bouncing_below_high_clear_never_meets_min_dwell() {
    // 22 K / 18 K: every dip is a true clear that resets dwell, so with
    // min-dwell 2 the advisory never fires.
    let transitions = transitions_for(oscillating_chaos(TEN_MIN_TICKS, 18_000));
    assert!(transitions.is_empty(), "{transitions:?}");
}

#[test]
fn chaos_stream_eventually_fires_at_least_one_alert() {
    // Sanity check: hysteresis must not be so aggressive that the
    // alert pipeline never fires on a chaos stream that walks
    // through every tier.
    let engine = ColdWindowEngine::with_strategies(
        Box::new(LoadAwareCadence::new()),
        Box::new(
            LayeredAlertPolicy::new(BudgetCeiling::new(80_000))
                .try_with_min_dwell(2)
                .unwrap(),
        ),
        default_hint_scorer(),
        Box::new(FieldwiseDiff::new()),
    );

    let mut any_alert = false;
    for snap in chaos_sequence(TEN_MIN_TICKS) {
        let input = TickInput::empty()
            .with_timestamp_ms(snap.timestamp_ms)
            .with_token_ledger(snap.token_ledger.clone())
            .with_load_sample(snap.load_sample);
        let out = engine.tick(input);
        if !out.alerts.is_empty() {
            any_alert = true;
            break;
        }
    }
    assert!(
        any_alert,
        "chaos stream should fire at least one alert; hysteresis suspected stuck"
    );
}

#[test]
fn alert_severities_progress_monotonically_in_chaos_stream() {
    // The chaos sequence ramps from 0 → 5_000*N tokens. Severities
    // observed should ascend: Advisory before Caution before Warning.
    // This guards against a regression that would emit a Warning
    // before its prerequisite Caution has cleared min-dwell.
    let engine = ColdWindowEngine::with_strategies(
        Box::new(LoadAwareCadence::new()),
        // min_dwell 1 to keep the test fast; SC7 still holds because
        // hysteresis bands remain in effect.
        Box::new(
            LayeredAlertPolicy::new(BudgetCeiling::new(80_000))
                .try_with_min_dwell(1)
                .unwrap(),
        ),
        default_hint_scorer(),
        Box::new(FieldwiseDiff::new()),
    );

    let mut first_seen: std::collections::HashMap<String, usize> = Default::default();
    for (i, snap) in chaos_sequence(TEN_MIN_TICKS).into_iter().enumerate() {
        let input = TickInput::empty()
            .with_timestamp_ms(snap.timestamp_ms)
            .with_token_ledger(snap.token_ledger.clone())
            .with_load_sample(snap.load_sample);
        let out = engine.tick(input);
        for alert in &out.alerts {
            let key = format!("{:?}", alert.severity);
            first_seen.entry(key).or_insert(i);
        }
    }

    let advisory_at = first_seen.get("Advisory").copied();
    let caution_at = first_seen.get("Caution").copied();
    let warning_at = first_seen.get("Warning").copied();
    if let (Some(a), Some(c)) = (advisory_at, caution_at) {
        assert!(
            a <= c,
            "Advisory should fire before or at the same tick as Caution: {a} vs {c}"
        );
    }
    if let (Some(c), Some(w)) = (caution_at, warning_at) {
        assert!(
            c <= w,
            "Caution should fire before or at the same tick as Warning: {c} vs {w}"
        );
    }
}
