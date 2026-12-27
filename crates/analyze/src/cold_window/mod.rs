//! Cold-window real-time analysis subsystem.
//!
//! Hosts the per-tick producer (`ColdWindowEngine`) and the strategy
//! traits that govern its behavior (`AlertPolicy`, `HintScorer`,
//! `ResearchBudget`, `SnapshotDiff`, `CadenceStrategy`). The producer
//! broadcasts `Arc<WindowSnapshot>` over a bounded
//! `tokio::sync::broadcast` channel; consumers (TUI in
//! `skrills-dashboard`, browser SSE handler in `skrills-server`)
//! subscribe to the same bus.
//!
//! Resource bounds:
//!
//! - Broadcast channel capacity: [`SNAPSHOT_CHANNEL_CAPACITY`].
//!   Lagging subscribers drop and the engine logs a `Status`-tier
//!   alert; the producer never blocks.
//!
//! Strategy contracts are in [`traits`]; the default cadence is in
//! [`cadence`]. Default trait implementations are `LayeredAlertPolicy`
//! (in [`alert`]), `MultiSignalScorer` (in `skrills-intelligence`),
//! `BucketedBudget` (in `skrills-tome`), and `FieldwiseDiff` (in
//! [`diff`]).

pub mod alert;
pub mod cadence;
pub mod diff;
pub mod engine;
pub mod plugin_health;
pub mod skill_collector;
pub mod traits;

#[cfg(feature = "intelligence-scorer")]
pub use engine::DefaultHintScorer;
pub use engine::{default_hint_scorer, ColdWindowEngine, KeepOrderScorer, TickInput};
pub use plugin_health::{CollectorOutput, MalformedPlugin, PluginHealthCollector};
pub use skill_collector::{MalformedSkillEntry, SkillCollector, SkillCollectorOutput};

/// Broadcast capacity: lagging subscribers drop after this many
/// queued snapshots so the producer never blocks (R11 bound).
pub const SNAPSHOT_CHANNEL_CAPACITY: usize = 16;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_capacity_matches_plan() {
        // R11 resource-bounds invariants:
        assert_eq!(SNAPSHOT_CHANNEL_CAPACITY, 16);
    }
}
