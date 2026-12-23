//! SQLite-based metrics collection for skrills.
//!
//! This crate provides utilities for:
//! - Recording skill invocations with timing and token usage
//! - Storing skill loads read from agent transcripts
//! - Tracking validation run results
//! - Logging sync events (push/pull operations)
//! - Querying historical metrics and statistics
//!
//! Data is stored in `~/.skrills/metrics.db` using WAL mode for concurrent access.
//! Opening the persistent store deletes rows older than 30 days, except skill
//! loads, which are kept because their transcripts may be gone;
//! `cleanup_old_data` applies a different window on demand.
//!
//! # Examples
//!
//! ```no_run
//! use skrills_metrics::MetricsCollector;
//!
//! let collector = MetricsCollector::new().unwrap();
//! collector.record_skill_invocation("my-skill", 150, true, Some(1024)).unwrap();
//! let stats = collector.get_skill_stats("my-skill").unwrap();
//! println!("Total invocations: {}", stats.total_invocations());
//! ```

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod baseline;
mod collector;
mod error;
mod loads;
mod schema;
mod types;

pub use baseline::{
    BaselineQuery, METRIC_RULE_DURATION_MS, METRIC_SKILL_DURATION_MS, METRIC_SKILL_TOKENS,
    MIN_BASELINE_SAMPLES,
};
pub use collector::{MetricsCollector, StorageMode};
pub use error::{MetricsError, Result};
pub use loads::{LoadCount, NewSkillLoad, SkillLoadEvent, SkillLoadReport, SkillLoadStats};
pub use types::{
    AnalyticsSummary, MetricEvent, RuleAnalyticsSummary, RuleEffectiveness, RuleOutcome,
    RuleTriggerDetail, SkillStats, SyncDetail, SyncOperation, SyncStatus, SyncSummary, TopSkill,
    ValidationDetail, ValidationSummary,
};
