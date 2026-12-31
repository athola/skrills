//! Typed errors for the sync subsystem.
//!
//! The crate's public surface still uses `anyhow::Error` for ergonomic
//! propagation (`crate::Error` / `crate::Result`); typed variants are
//! defined here so callers can pattern-match on specific failure modes
//! after downcasting. Adapters refuse a mutating sync call with
//! [`SyncError::KillSwitchEngaged`] when the cold-window kill-switch is
//! engaged (FR12).

use thiserror::Error;

/// Typed sync-layer errors. Convertible into `anyhow::Error` via `?`.
///
/// Non-exhaustive: a match needs a `_` arm, so a new failure mode is not a
/// breaking change.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncError {
    /// The cold-window kill-switch is engaged: a previous tick observed
    /// cumulative token usage at or above the configured ceiling and
    /// instructed sync to refuse further mutating writes.
    #[error(
        "cold-window kill-switch engaged; sync writes refuse until the operator releases the switch"
    )]
    KillSwitchEngaged,
    /// The person answering an interactive sync cancelled the prompts. Every
    /// decision for a target is asked before its first write, so none of
    /// this target's items were written. A run over several targets (such
    /// as `sync-all --interactive`) has already written the earlier ones;
    /// `skrills sync-rollback` undoes them.
    #[error(
        "interactive sync cancelled before any item was written to this target; targets synced \
         earlier in the run keep their changes (`skrills sync-rollback` undoes them)"
    )]
    InteractiveAborted,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `sync-all --interactive` writes targets one after another, so a cancel
    /// at the second target cannot promise that nothing was written.
    #[test]
    fn a_cancel_claims_only_the_current_target_and_names_rollback() {
        let msg = SyncError::InteractiveAborted.to_string();

        assert!(msg.contains("this target"), "{msg}");
        assert!(msg.contains("skrills sync-rollback"), "{msg}");
        assert!(!msg.contains("nothing was written"), "{msg}");
    }
}
