//! Wire-format types for the cold-window snapshot.
//!
//! Type design rules (proto3-friendly):
//!
//! - All enum variants use tagged unions where they carry payload (proto3
//!   `oneof`-compatible). Unit-only enums serialize as bare strings
//!   (proto3 `enum`-compatible).
//! - All `Option<T>` fields stay explicit; no `#[serde(default)]` shortcuts
//!   that would erase the optional/required distinction at the wire level.
//! - All collections are `Vec<T>` or maps with primitive keys.
//! - All timestamps are `u64` milliseconds since UNIX epoch (mappable to
//!   `google.protobuf.Timestamp` when the gRPC follow-up lands).

use serde::{Deserialize, Serialize};

use crate::newtypes::{Fingerprint, Score, TokenTotal};

/// A single immutable snapshot of the cold-window's view of the
/// skrills ecosystem at one tick.
///
/// Producers create exactly one of these per tick. Both the TUI
/// (`skrills_dashboard`) and the browser SSE handler
/// (`skrills_server`) render this same artifact; drift between
/// surfaces is structurally impossible because the artifact is the
/// contract.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WindowSnapshot {
    /// Monotonic snapshot version (incremented per tick).
    pub version: u64,
    /// Wall-clock timestamp at tick start (UNIX epoch milliseconds).
    pub timestamp_ms: u64,
    /// Per-source token attribution.
    pub token_ledger: TokenLedger,
    /// Active alerts in tier-then-recency order.
    pub alerts: Vec<Alert>,
    /// Ranked hints (highest-score first).
    pub hints: Vec<ScoredHint>,
    /// Research findings attached to this tick (may be empty).
    pub research_findings: Vec<ResearchFinding>,
    /// Plugin health reports (from `health.toml` participants).
    pub plugin_health: Vec<PluginHealth>,
    /// Load sample driving adaptive cadence at this tick.
    pub load_sample: LoadSample,
    /// Effective duration until the next tick fires (milliseconds).
    pub next_tick_ms: u64,
}

impl WindowSnapshot {
    /// Human-readable cadence label including the adaptive-state suffix.
    ///
    /// Format: `tick: {secs:.1}s [active edit | load N.NN | base]`. The
    /// suffix priority is `active edit` (last edit younger than 10s) >
    /// `load` (loadavg above zero) > `base` (default). Both the HTTP
    /// SSE handler and the TUI status bar render this exact string so
    /// surfaces stay byte-for-byte identical.
    #[must_use]
    pub fn cadence_label(&self) -> String {
        let secs = (self.next_tick_ms as f64) / 1_000.0;
        let suffix = match self.load_sample.last_edit_age_ms {
            Some(age) if age < 10_000 => "[active edit]".to_string(),
            _ => {
                if self.load_sample.loadavg_1min > 0.0 {
                    format!("[load {:.2}]", self.load_sample.loadavg_1min)
                } else {
                    "[base]".to_string()
                }
            }
        };
        format!("tick: {secs:.1}s {suffix}")
    }
}

/// Research-quota pair surfaced on the status bar.
///
/// Replaces the prior `Option<(u32, u32)>` representation, which was
/// silently bug-prone: callers had to remember whether the tuple was
/// `(used, total)` or `(remaining, capacity)`, and a flipped pair
/// produced inverted displays without any compile-time signal.
///
/// Semantics: `used` is the count of tokens consumed so far this
/// hour, `total` is the per-hour capacity. The status bar historically
/// renders `quota: {available}/{total}` where `available = total -
/// used`, so [`Self::available`] is the field the renderer pulls.
///
/// Construction is `new(used, total)`; named-field accessors prevent
/// the historical "did I get the order right?" bug class.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResearchQuota {
    /// Tokens already consumed this hour.
    pub used: u32,
    /// Per-hour capacity.
    pub total: u32,
}

impl ResearchQuota {
    /// Construct from a `(used, total)` pair.
    #[must_use]
    pub fn new(used: u32, total: u32) -> Self {
        Self { used, total }
    }

    /// Tokens already consumed this hour.
    #[must_use]
    pub fn used(&self) -> u32 {
        self.used
    }

    /// Per-hour capacity.
    #[must_use]
    pub fn total(&self) -> u32 {
        self.total
    }

    /// Tokens still available this hour (`total - used`, saturating).
    #[must_use]
    pub fn available(&self) -> u32 {
        self.total.saturating_sub(self.used)
    }
}

/// 4-tier alert severity, mapped from FAA AC 25.1322-1 cockpit CAS.
///
/// `Warning` interrupts; `Caution` and below are panel-only.
///
/// Serialization writes the bare lowercase variant name (`"warning"`)
/// for proto3 `enum`-compatibility today. Deserialization additionally
/// accepts the tagged form `{"kind":"warning"}` for forward-compat
/// with a future wire format that will introduce variants carrying
/// payload. See the `serde_impls` module.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Hard limit breached; requires per-row dismissal; bell on first sight.
    Warning,
    /// Threshold crossed with hysteresis; panel-visible; amber visual cue.
    Caution,
    /// Awareness-only; cyan; cleared by master-ack.
    Advisory,
    /// Informational; auto-clears when condition resolves.
    Status,
}

impl Severity {
    /// Short 4-character label used by the alert pane and SSE
    /// fragments. Centralized here so the TUI and
    /// browser can never drift on the user-visible tag.
    #[must_use]
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Warning => "WARN",
            Self::Caution => "CAUT",
            Self::Advisory => "ADVI",
            Self::Status => "STAT",
        }
    }

    /// CSS class of this tier in the browser surface.
    #[must_use]
    pub fn css_class(&self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Caution => "caution",
            Self::Advisory => "advisory",
            Self::Status => "status",
        }
    }

    /// Sort rank used by alert renderers (lower rank surfaces first).
    /// Warning < Caution < Advisory < Status.
    #[must_use]
    pub fn rank(&self) -> u8 {
        match self {
            Self::Warning => 0,
            Self::Caution => 1,
            Self::Advisory => 2,
            Self::Status => 3,
        }
    }
}

/// Hysteresis-banded threshold for an alert: re-arming requires
/// re-crossing the matching `*_clear` value.
///
/// Construction is gated through [`AlertBand::new`] which validates
/// the four thresholds. Fields are crate-private so producers outside
/// `skrills_snapshot` must go through the validating constructor.
/// `Deserialize` is implemented manually (see `serde_impls`) so JSON
/// payloads from non-Rust producers or tampered SSE traffic also
/// re-validate via [`AlertBand::new`] and reject NaN, misordered, or
/// inverted clear thresholds the same way as direct construction.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct AlertBand {
    /// Lower fire threshold.
    pub(crate) low: f64,
    /// Lower re-arm threshold (must re-cross to fire again).
    pub(crate) low_clear: f64,
    /// Upper fire threshold.
    pub(crate) high: f64,
    /// Upper re-arm threshold.
    pub(crate) high_clear: f64,
}

/// Validation failure when constructing an [`AlertBand`].
///
/// See [`AlertBand::new`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandError {
    /// `low > high`: the fire thresholds are inverted.
    MisorderedThresholds,
    /// One or more thresholds is `NaN`.
    NaNValue,
    /// One or more thresholds is infinite. JSON has no infinity, so it
    /// serializes as `null` and the band could not be read back.
    NonFinite,
    /// A `*_clear` value sits on the wrong side of its fire threshold,
    /// so hysteresis can never re-arm. The expected ordering is
    /// `low <= low_clear <= high_clear <= high`.
    InvalidClear,
}

impl core::fmt::Display for BandError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::MisorderedThresholds => write!(f, "AlertBand: low must be <= high"),
            Self::NonFinite => write!(f, "AlertBand: thresholds must be finite"),
            Self::NaNValue => write!(f, "AlertBand: thresholds may not be NaN"),
            Self::InvalidClear => write!(
                f,
                "AlertBand: clear thresholds must satisfy low <= low_clear <= high_clear <= high"
            ),
        }
    }
}

impl std::error::Error for BandError {}

impl AlertBand {
    /// Construct a validated `AlertBand`.
    ///
    /// Returns [`BandError`] when the thresholds are inverted, contain
    /// `NaN`, or have clear values that prevent hysteresis from re-
    /// arming.
    pub fn new(low: f64, low_clear: f64, high: f64, high_clear: f64) -> Result<Self, BandError> {
        if [low, low_clear, high, high_clear]
            .iter()
            .any(|v| v.is_nan())
        {
            return Err(BandError::NaNValue);
        }
        if [low, low_clear, high, high_clear]
            .iter()
            .any(|v| v.is_infinite())
        {
            return Err(BandError::NonFinite);
        }
        if low > high {
            return Err(BandError::MisorderedThresholds);
        }
        // Hysteresis sanity: clear thresholds must sit between the
        // fire thresholds. The expected layout (per spec § 3.4) is:
        //   low  <=  low_clear  <=  high_clear  <=  high
        if low_clear < low || high_clear > high || low_clear > high_clear {
            return Err(BandError::InvalidClear);
        }
        Ok(Self {
            low,
            low_clear,
            high,
            high_clear,
        })
    }

    /// Lower fire threshold.
    #[must_use]
    pub fn low(&self) -> f64 {
        self.low
    }

    /// Lower re-arm threshold.
    #[must_use]
    pub fn low_clear(&self) -> f64 {
        self.low_clear
    }

    /// Upper fire threshold.
    #[must_use]
    pub fn high(&self) -> f64 {
        self.high
    }

    /// Upper re-arm threshold.
    #[must_use]
    pub fn high_clear(&self) -> f64 {
        self.high_clear
    }
}

/// A single alert raised by the alert policy.
///
/// Built with [`Alert::new`], which refuses an empty fingerprint: alerts
/// are grouped by it, so two without one would count as the same alert.
/// Deserializing refuses it too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Alert {
    /// Stable identifier for grouping and dedup.
    #[serde(deserialize_with = "crate::serde_impls::non_empty_fingerprint")]
    pub fingerprint: Fingerprint,
    /// Severity tier.
    pub severity: Severity,
    /// Short headline.
    pub title: String,
    /// Detailed message.
    pub message: String,
    /// Threshold band when the alert is value-driven.
    pub band: Option<AlertBand>,
    /// First-fire timestamp (UNIX epoch ms).
    pub fired_at_ms: u64,
    /// How many consecutive ticks the underlying condition has held.
    pub dwell_ticks: u32,
}

/// The fingerprint given to [`Alert::new`] was empty.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EmptyFingerprint;

impl core::fmt::Display for EmptyFingerprint {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Alert: fingerprint must not be empty")
    }
}

impl std::error::Error for EmptyFingerprint {}

impl Alert {
    /// An alert without a band, first fired at 0 and seen for one tick.
    pub fn new(
        fingerprint: impl Into<Fingerprint>,
        severity: Severity,
        title: impl Into<String>,
        message: impl Into<String>,
    ) -> Result<Self, EmptyFingerprint> {
        let fingerprint = fingerprint.into();
        if fingerprint.as_str().is_empty() {
            return Err(EmptyFingerprint);
        }
        Ok(Self {
            fingerprint,
            severity,
            title: title.into(),
            message: message.into(),
            band: None,
            fired_at_ms: 0,
            dwell_ticks: 1,
        })
    }

    /// Set the threshold band of a value-driven alert.
    #[must_use]
    pub fn with_band(mut self, band: AlertBand) -> Self {
        self.band = Some(band);
        self
    }

    /// Set when the alert first fired, in UNIX milliseconds.
    #[must_use]
    pub fn with_fired_at_ms(mut self, fired_at_ms: u64) -> Self {
        self.fired_at_ms = fired_at_ms;
        self
    }

    /// Set how many consecutive ticks the condition has held.
    #[must_use]
    pub fn with_dwell_ticks(mut self, dwell_ticks: u32) -> Self {
        self.dwell_ticks = dwell_ticks;
        self
    }
}

/// How many alerts there are of each severity.
///
/// Displays as `W:1 C:0 A:2 S:0`, the form both status bars show.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct AlertCounts {
    /// Warning-tier count.
    pub warning: usize,
    /// Caution-tier count.
    pub caution: usize,
    /// Advisory-tier count.
    pub advisory: usize,
    /// Status-tier count.
    pub status: usize,
}

impl AlertCounts {
    /// Total count across all tiers.
    #[must_use]
    pub fn total(&self) -> usize {
        self.warning + self.caution + self.advisory + self.status
    }
}

impl<'a> FromIterator<&'a Alert> for AlertCounts {
    fn from_iter<I: IntoIterator<Item = &'a Alert>>(alerts: I) -> Self {
        let mut counts = Self::default();
        for alert in alerts {
            match alert.severity {
                Severity::Warning => counts.warning += 1,
                Severity::Caution => counts.caution += 1,
                Severity::Advisory => counts.advisory += 1,
                Severity::Status => counts.status += 1,
            }
        }
        counts
    }
}

impl core::fmt::Display for AlertCounts {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "W:{} C:{} A:{} S:{}",
            self.warning, self.caution, self.advisory, self.status
        )
    }
}

/// Categories for hints; mirrors the recommender's signal taxonomy.
///
/// See [`Severity`] for notes on the read-tolerant deserialization path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HintCategory {
    /// Token-cost reduction opportunity.
    Token,
    /// Validation regression or failure.
    Validation,
    /// Redundant capability across skills/plugins.
    Redundancy,
    /// Sync drift between sources.
    SyncDrift,
    /// Skill quality score deviation.
    Quality,
}

impl HintCategory {
    /// Lowercase label used in the hint pane, the SSE hint fragment,
    /// and the CLI help output. Centralized here so
    /// the kebab-case form for `SyncDrift` is settled in one place.
    #[must_use]
    pub fn label(&self) -> &'static str {
        match self {
            Self::Token => "token",
            Self::Validation => "validation",
            Self::Redundancy => "redundancy",
            Self::SyncDrift => "sync-drift",
            Self::Quality => "quality",
        }
    }
}

/// A raw hint produced by the intelligence crate's recommender.
///
/// Built with [`Hint::new`], which checks the ranges below.
/// Deserializing checks them too.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Hint {
    /// Skill or plugin URI the hint targets.
    pub uri: String,
    /// Hint category.
    pub category: HintCategory,
    /// Human-readable description.
    pub message: String,
    /// How often this hint surfaces (frequency signal).
    pub frequency: u32,
    /// Estimated impact magnitude (0.0-10.0).
    #[serde(deserialize_with = "crate::serde_impls::zero_to_ten")]
    pub impact: f64,
    /// Estimated remediation ease (0.0-10.0; higher = easier).
    #[serde(deserialize_with = "crate::serde_impls::zero_to_ten")]
    pub ease_score: f64,
    /// Age in days since the underlying signal first appeared; not negative.
    #[serde(deserialize_with = "crate::serde_impls::non_negative")]
    pub age_days: f64,
}

/// The numbers a [`Hint`] is ranked by. Named, because three of the four
/// share a type; see the fields of `Hint` for their meaning and range.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct HintSignals {
    /// How often the hint surfaces.
    pub frequency: u32,
    /// Impact, 0.0 to 10.0.
    pub impact: f64,
    /// Remediation ease, 0.0 to 10.0.
    pub ease_score: f64,
    /// Age in days, 0.0 or more.
    pub age_days: f64,
}

/// A number given to [`Hint::new`] was outside its range or not finite.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HintError {
    /// `impact` was not within 0.0 to 10.0.
    Impact,
    /// `ease_score` was not within 0.0 to 10.0.
    EaseScore,
    /// `age_days` was negative or not finite.
    AgeDays,
}

impl core::fmt::Display for HintError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Impact => write!(f, "Hint: impact must be within 0-10"),
            Self::EaseScore => write!(f, "Hint: ease_score must be within 0-10"),
            Self::AgeDays => write!(f, "Hint: age_days must be finite and not negative"),
        }
    }
}

impl std::error::Error for HintError {}

impl Hint {
    /// Build a hint, checking each signal's range.
    pub fn new(
        uri: impl Into<String>,
        category: HintCategory,
        message: impl Into<String>,
        signals: HintSignals,
    ) -> Result<Self, HintError> {
        let HintSignals {
            frequency,
            impact,
            ease_score,
            age_days,
        } = signals;
        if !is_zero_to_ten(impact) {
            return Err(HintError::Impact);
        }
        if !is_zero_to_ten(ease_score) {
            return Err(HintError::EaseScore);
        }
        if !is_non_negative(age_days) {
            return Err(HintError::AgeDays);
        }
        Ok(Self {
            uri: uri.into(),
            category,
            message: message.into(),
            frequency,
            impact,
            ease_score,
            age_days,
        })
    }
}

/// Whether `value` is within 0.0 to 10.0; false for NaN.
pub(crate) fn is_zero_to_ten(value: f64) -> bool {
    (0.0..=10.0).contains(&value)
}

/// Whether `value` is finite and not negative.
pub(crate) fn is_non_negative(value: f64) -> bool {
    value.is_finite() && value >= 0.0
}

/// A hint with its computed score, ready for ranked display.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScoredHint {
    /// The original hint.
    pub hint: Hint,
    /// Combined score from the active `HintScorer`.
    pub score: Score,
    /// User-pinned (sticks to top regardless of score).
    pub pinned: bool,
}

/// Source channel for a research finding.
///
/// See [`Severity`] for notes on the read-tolerant deserialization path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ResearchChannel {
    /// GitHub code search. Named explicitly: kebab-case splits `GitHub`
    /// into `git-hub`, which is not what producers or the server send.
    #[serde(rename = "github")]
    GitHub,
    /// Hacker News discourse.
    HackerNews,
    /// Lobsters discourse.
    Lobsters,
    /// Academic paper (arXiv, Semantic Scholar).
    Paper,
    /// TRIZ cross-domain analogy.
    Triz,
}

impl ResearchChannel {
    /// Short label used by the research pane row and the SSE channel
    /// tag. Centralized here so the TUI and browser
    /// stay byte-identical on this field.
    #[must_use]
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::GitHub => "GitHub",
            Self::HackerNews => "HN",
            Self::Lobsters => "Lobsters",
            Self::Paper => "Paper",
            Self::Triz => "TRIZ",
        }
    }

    /// CSS class of this channel in the browser surface.
    #[must_use]
    pub fn css_class(&self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::HackerNews => "hn",
            Self::Lobsters => "lobsters",
            Self::Paper => "paper",
            Self::Triz => "triz",
        }
    }
}

/// A research finding surfaced asynchronously by the tome dispatcher.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResearchFinding {
    /// Topic fingerprint that triggered this fetch.
    pub fingerprint: Fingerprint,
    /// Source channel.
    pub channel: ResearchChannel,
    /// Result title.
    pub title: String,
    /// Canonical URL.
    pub url: String,
    /// Channel-specific score (e.g. HN points, GitHub stars, semantic relevance).
    pub score: f64,
    /// When the dispatcher fetched this (UNIX epoch ms).
    pub fetched_at_ms: u64,
}

impl core::fmt::Display for ResearchFinding {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}#{}", self.fingerprint, self.channel.short_label())
    }
}

/// One row of the per-source token ledger.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TokenEntry {
    /// Source identifier (skill URI, plugin name, MCP name, etc.).
    pub source: String,
    /// Estimated tokens attributed to this source.
    pub tokens: u64,
}

/// Itemized token attribution for the snapshot.
///
/// Alerts at 20K (quadratic inflection), 50K (Willison MCP-overhead range), and
/// 100% of `--alert-budget`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TokenLedger {
    /// Per-skill attribution.
    pub per_skill: Vec<TokenEntry>,
    /// Per-plugin attribution (sum of skills + commands + agents).
    pub per_plugin: Vec<TokenEntry>,
    /// Per-MCP-server attribution (tool descriptions are the largest drain).
    pub per_mcp: Vec<TokenEntry>,
    /// Cumulative cache reads in active conversations.
    pub conversation_cache_reads: u64,
    /// Cumulative cache writes in active conversations.
    pub conversation_cache_writes: u64,
    /// Total tokens across all sources.
    pub total: TokenTotal,
}

/// Aggregate health status for a plugin.
///
/// `Unknown` is the [`Default`]: a freshly
/// constructed `PluginHealth` has not been measured yet, so reporting
/// `Ok` would launder absence-of-data into a positive result. Callers
/// that want `Ok` must say so explicitly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum HealthStatus {
    /// All checks passing.
    Ok,
    /// At least one warn-tier check.
    Warn,
    /// At least one error-tier check.
    Error,
    /// Plugin participation declared but checks unreachable, or
    /// status has not yet been measured. This is the `Default`.
    #[default]
    Unknown,
}

/// One named check inside a plugin's `health.toml` report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HealthCheck {
    /// Check identifier.
    pub name: String,
    /// Status of this individual check.
    pub status: HealthStatus,
    /// Optional human-readable detail.
    pub message: Option<String>,
}

/// Health report for a single plugin participating via `health.toml`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PluginHealth {
    /// Plugin name (matches discovery).
    pub plugin_name: String,
    /// Aggregate status across `checks`.
    pub overall: HealthStatus,
    /// Individual checks.
    pub checks: Vec<HealthCheck>,
}

/// Sampled load signal driving the adaptive cadence policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LoadSample {
    /// 1-minute load average from `/proc/loadavg` (or 0.0 on platforms
    /// without it; in which case cadence falls back to the base value).
    pub loadavg_1min: f64,
    /// Time since the most recent skill / plugin source-file edit
    /// (milliseconds). `None` when no recent edit has been observed.
    pub last_edit_age_ms: Option<u64>,
}

/// Decide whether the research dispatcher should issue an external
/// fetch for a given topic fingerprint.
///
/// Defines the contract between the cold-window producer
/// (`skrills_analyze::cold_window`) and the dispatcher
/// implementation (`skrills_tome::dispatcher::BucketedBudget` in
/// production). Co-located with [`WindowSnapshot`] because the
/// trait's argument type lives here and the trait itself is part of
/// the producer-consumer contract this crate carries.
pub trait ResearchBudget: Send + Sync {
    /// Return true when an external fetch is permitted for the given
    /// fingerprint at this moment, false when the budget refuses.
    fn should_query(
        &self,
        snapshot: &WindowSnapshot,
        topic_fingerprint: &Fingerprint,
        last_query: Option<std::time::Instant>,
    ) -> bool;
}
