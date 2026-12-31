//! Cold-window snapshot fixtures.
//!
//! In-memory `WindowSnapshot` builders used by engine tests in
//! `skrills_analyze::cold_window::engine` and downstream
//! crates. Full filesystem-tree fixtures (200 skills + 50 commands +
//! 20 plugins) live alongside their
//! consuming benchmarks; this module focuses on the in-memory
//! shapes the engine needs right now.

use skrills_snapshot::{
    Alert, HealthCheck, HealthStatus, Hint, HintCategory, HintSignals, LoadSample, PluginHealth,
    ResearchChannel, ResearchFinding, ScoredHint, TokenEntry, TokenLedger, TokenTotal,
    WindowSnapshot,
};

/// Fluent builder for test `WindowSnapshot`s.
///
/// Starts from [`empty_snapshot`] or [`standard_snapshot`], so a test
/// names only the fields it is about and a new snapshot field is given
/// its test default here, once.
///
/// ```
/// use skrills_test_utils::cold_window_fixtures::WindowSnapshotBuilder;
///
/// let snapshot = WindowSnapshotBuilder::empty().with_total(42).build();
/// assert_eq!(snapshot.token_ledger.total.get(), 42);
/// ```
#[derive(Clone, Debug)]
#[must_use]
pub struct WindowSnapshotBuilder(WindowSnapshot);

impl WindowSnapshotBuilder {
    /// Start from [`empty_snapshot`].
    pub fn empty() -> Self {
        Self(empty_snapshot())
    }

    /// Start from [`standard_snapshot`].
    pub fn standard() -> Self {
        Self(standard_snapshot())
    }

    /// Set the snapshot version.
    pub fn with_version(mut self, version: u64) -> Self {
        self.0.version = version;
        self
    }

    /// Set the tick timestamp, in UNIX milliseconds.
    pub fn with_timestamp_ms(mut self, timestamp_ms: u64) -> Self {
        self.0.timestamp_ms = timestamp_ms;
        self
    }

    /// Set the ledger's total and leave its breakdown alone.
    pub fn with_total(mut self, total: impl Into<TokenTotal>) -> Self {
        self.0.token_ledger.total = total.into();
        self
    }

    /// Replace the whole token ledger.
    pub fn with_token_ledger(mut self, token_ledger: TokenLedger) -> Self {
        self.0.token_ledger = token_ledger;
        self
    }

    /// Replace the alerts.
    pub fn with_alerts(mut self, alerts: Vec<Alert>) -> Self {
        self.0.alerts = alerts;
        self
    }

    /// Replace the hints.
    pub fn with_hints(mut self, hints: Vec<ScoredHint>) -> Self {
        self.0.hints = hints;
        self
    }

    /// Replace the research findings.
    pub fn with_research_findings(mut self, findings: Vec<ResearchFinding>) -> Self {
        self.0.research_findings = findings;
        self
    }

    /// Replace the plugin health reports.
    pub fn with_plugin_health(mut self, plugin_health: Vec<PluginHealth>) -> Self {
        self.0.plugin_health = plugin_health;
        self
    }

    /// Set the load sample.
    pub fn with_load(mut self, load_sample: LoadSample) -> Self {
        self.0.load_sample = load_sample;
        self
    }

    /// Set the delay until the next tick, in milliseconds.
    pub fn with_next_tick_ms(mut self, next_tick_ms: u64) -> Self {
        self.0.next_tick_ms = next_tick_ms;
        self
    }

    /// Return the finished snapshot.
    #[must_use]
    pub fn build(self) -> WindowSnapshot {
        self.0
    }
}

/// Build an empty `WindowSnapshot` baseline. Useful as `prev` in
/// diff tests where only the `curr` snapshot matters.
pub fn empty_snapshot() -> WindowSnapshot {
    WindowSnapshot {
        version: 0,
        timestamp_ms: 1_700_000_000_000,
        token_ledger: TokenLedger::default(),
        alerts: vec![],
        hints: vec![],
        research_findings: vec![],
        plugin_health: vec![],
        load_sample: LoadSample::default(),
        next_tick_ms: 2_000,
    }
}

/// A canonical small fixture used by engine integration tests.
///
/// Contents:
/// - 3 skills (each ~300 tokens)
/// - 2 plugins (sums of skill totals)
/// - 1 MCP server (40K tokens, well above the Caution threshold)
/// - 1 plugin health report with one passing check
/// - Total tokens 40K + 3*300 + 2*450 = 41,800
pub fn standard_snapshot() -> WindowSnapshot {
    WindowSnapshot {
        version: 1,
        timestamp_ms: 1_700_000_000_000,
        token_ledger: TokenLedger {
            per_skill: vec![
                TokenEntry {
                    source: "skill://demo-a".into(),
                    tokens: 300,
                },
                TokenEntry {
                    source: "skill://demo-b".into(),
                    tokens: 300,
                },
                TokenEntry {
                    source: "skill://demo-c".into(),
                    tokens: 300,
                },
            ],
            per_plugin: vec![
                TokenEntry {
                    source: "plugin://alpha".into(),
                    tokens: 450,
                },
                TokenEntry {
                    source: "plugin://beta".into(),
                    tokens: 450,
                },
            ],
            per_mcp: vec![TokenEntry {
                source: "mcp://github".into(),
                tokens: 40_000,
            }],
            conversation_cache_reads: 100_000,
            conversation_cache_writes: 5_000,
            total: TokenTotal::new(41_800),
        },
        alerts: vec![],
        hints: vec![sample_scored_hint(
            sample_hint("skill://demo-a", HintCategory::Token, 5, 6.0, 4.0, 1.0),
            7.5,
            false,
        )],
        research_findings: vec![],
        plugin_health: vec![PluginHealth {
            plugin_name: "alpha".into(),
            overall: HealthStatus::Ok,
            checks: vec![HealthCheck {
                name: "manifest-parses".into(),
                status: HealthStatus::Ok,
                message: None,
            }],
        }],
        load_sample: LoadSample {
            loadavg_1min: 0.42,
            last_edit_age_ms: Some(8_000),
        },
        next_tick_ms: 2_000,
    }
}

/// Build a `LoadSample` representing a high-CPU-pressure tick.
///
/// Used by adaptive-cadence tests; satisfies the load_ratio > 0.9
/// branch in `LoadAwareCadence::next_tick` on a 4-core baseline.
pub fn high_load_sample() -> LoadSample {
    LoadSample {
        loadavg_1min: 4.0,
        last_edit_age_ms: None,
    }
}

/// Build a `LoadSample` representing an actively-edited tick.
///
/// Used by adaptive-cadence tests; satisfies the recent-edit branch.
pub fn active_edit_sample() -> LoadSample {
    LoadSample {
        loadavg_1min: 0.1,
        last_edit_age_ms: Some(3_000),
    }
}

/// Build a stream of N synthetic snapshots that exercise the alert
/// pipeline: each tick adds 5K tokens to the MCP source so the total
/// crosses Advisory → Caution → Warning → kill-switch over the
/// stream. Used by chaos-style tests.
///
/// Tick `t` has total tokens = `5_000 * t` (clamped at `u64::MAX`).
pub fn chaos_sequence(n_ticks: usize) -> Vec<WindowSnapshot> {
    (0..n_ticks)
        .map(|t| {
            let total = (t as u64).saturating_mul(5_000);
            // The fixed skill and plugin entries total 1,800; a tick below
            // that carries none, so the parts always sum to `total`.
            let fixed_parts = total >= 1_800;
            let mcp_tokens = total.saturating_sub(1_800);
            WindowSnapshotBuilder::empty()
                .with_version(t as u64)
                .with_timestamp_ms(1_700_000_000_000 + (t as u64) * 2_000)
                .with_token_ledger(TokenLedger {
                    per_skill: if fixed_parts {
                        vec![
                            TokenEntry {
                                source: "skill://demo-a".into(),
                                tokens: 300,
                            },
                            TokenEntry {
                                source: "skill://demo-b".into(),
                                tokens: 300,
                            },
                            TokenEntry {
                                source: "skill://demo-c".into(),
                                tokens: 300,
                            },
                        ]
                    } else {
                        Vec::new()
                    },
                    per_plugin: if fixed_parts {
                        vec![
                            TokenEntry {
                                source: "plugin://alpha".into(),
                                tokens: 450,
                            },
                            TokenEntry {
                                source: "plugin://beta".into(),
                                tokens: 450,
                            },
                        ]
                    } else {
                        Vec::new()
                    },
                    per_mcp: vec![TokenEntry {
                        source: "mcp://github".into(),
                        tokens: mcp_tokens,
                    }],
                    conversation_cache_reads: 0,
                    conversation_cache_writes: 0,
                    total: total.into(),
                })
                .build()
        })
        .collect()
}

/// Construct a `Hint` with explicit fields for fixture-style use.
pub fn sample_hint(
    uri: &str,
    category: HintCategory,
    frequency: u32,
    impact: f64,
    ease_score: f64,
    age_days: f64,
) -> Hint {
    Hint::new(
        uri,
        category,
        format!("synthetic hint for {uri}"),
        HintSignals {
            frequency,
            impact,
            ease_score,
            age_days,
        },
    )
    .expect("signals are in range")
}

/// Construct a `ScoredHint` with computed score (caller-provided).
pub fn sample_scored_hint(hint: Hint, score: f64, pinned: bool) -> ScoredHint {
    ScoredHint {
        hint,
        score: score.into(),
        pinned,
    }
}

/// Construct a `ResearchFinding` for fixture-style use.
pub fn sample_research_finding(
    fingerprint: &str,
    channel: ResearchChannel,
    title: &str,
    score: f64,
) -> ResearchFinding {
    ResearchFinding {
        fingerprint: fingerprint.into(),
        channel,
        title: title.to_string(),
        url: "https://example.com/finding".into(),
        score,
        fetched_at_ms: 1_700_000_000_000,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_snapshot_total_matches_breakdown() {
        let s = standard_snapshot();
        let mcp_total: u64 = s.token_ledger.per_mcp.iter().map(|e| e.tokens).sum();
        let skill_total: u64 = s.token_ledger.per_skill.iter().map(|e| e.tokens).sum();
        let plugin_total: u64 = s.token_ledger.per_plugin.iter().map(|e| e.tokens).sum();
        assert_eq!(
            mcp_total + skill_total + plugin_total,
            s.token_ledger.total.get()
        );
    }

    #[test]
    fn chaos_sequence_strictly_increases_total() {
        let seq = chaos_sequence(10);
        let totals: Vec<u64> = seq.iter().map(|s| s.token_ledger.total.get()).collect();
        for w in totals.windows(2) {
            assert!(w[1] > w[0], "totals should strictly increase: {totals:?}");
        }
    }

    #[test]
    fn chaos_sequence_first_tick_has_zero_tokens() {
        let seq = chaos_sequence(3);
        assert_eq!(seq[0].token_ledger.total.get(), 0);
    }

    #[test]
    fn high_load_sample_exceeds_default_quad_threshold() {
        let s = high_load_sample();
        // load_ratio = 4.0 / 4_cores = 1.0 > 0.9 (HEAVY_LOAD_THRESHOLD)
        assert!(s.loadavg_1min >= 4.0);
    }

    #[test]
    fn active_edit_sample_within_recent_edit_threshold() {
        let s = active_edit_sample();
        let age = s.last_edit_age_ms.expect("edit age set");
        // RECENT_EDIT_THRESHOLD_MS = 10_000
        assert!(age < 10_000);
    }

    #[test]
    fn sample_hint_round_trips_fields() {
        let h = sample_hint("skill://x", HintCategory::Quality, 3, 7.0, 4.0, 5.0);
        assert_eq!(h.uri, "skill://x");
        assert_eq!(h.category, HintCategory::Quality);
        assert_eq!(h.frequency, 3);
    }

    #[test]
    fn builder_sets_only_the_named_fields() {
        let built = WindowSnapshotBuilder::standard()
            .with_version(9)
            .with_total(7)
            .with_next_tick_ms(500)
            .build();

        let mut expected = standard_snapshot();
        expected.version = 9;
        expected.token_ledger.total = TokenTotal::new(7);
        expected.next_tick_ms = 500;
        let json = |s: &WindowSnapshot| serde_json::to_value(s).expect("snapshot serializes");
        assert_eq!(json(&built), json(&expected));
    }

    #[test]
    fn empty_snapshot_is_alertable_baseline() {
        let s = empty_snapshot();
        assert_eq!(s.token_ledger.total.get(), 0);
        assert!(s.alerts.is_empty());
    }

    #[test]
    fn chaos_sequence_parts_sum_to_the_total_on_every_tick() {
        for s in chaos_sequence(5) {
            let ledger = &s.token_ledger;
            let parts: u64 = ledger
                .per_skill
                .iter()
                .chain(&ledger.per_plugin)
                .chain(&ledger.per_mcp)
                .map(|e| e.tokens)
                .sum();
            assert_eq!(parts, ledger.total.get(), "tick {}", s.version);
        }
    }
}
