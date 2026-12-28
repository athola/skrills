//! Sync orchestrator that coordinates adapters and manages sync flow.

use crate::adapters::AgentAdapter;
use crate::common::Command;
use crate::conflict::Ledger;
use crate::decision::{DecisionScope, ItemDecider, ItemKind};
use crate::interactive::{changed_names, file_key, DecisionBook, Gate, Resolved};
use crate::models::transform_model;
use crate::report::{SkipReason, SyncReport, WriteReport};
use crate::Result;
use anyhow::{bail, Context};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// Parameters for a sync operation.
///
/// ```
/// use skrills_sync::SyncParams;
///
/// let params = SyncParams { dry_run: true, ..Default::default() };
/// assert!(params.dry_run);
/// assert!(params.sync_skills);
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncParams {
    /// Source agent name: "claude", "codex", or "auto"
    pub from: Option<String>,
    /// Perform dry run (preview only)
    pub dry_run: bool,
    /// Override the `skip_existing_*` flags.
    ///
    /// When `force` is true, `skip_existing_commands` and `skip_existing_instructions`
    /// are ignored and existing items are overwritten. It does not affect
    /// `interactive`: an interactive sync still asks about every change.
    pub force: bool,
    /// Sync skills
    #[serde(default = "default_true")]
    pub sync_skills: bool,
    /// Sync commands
    #[serde(default = "default_true")]
    pub sync_commands: bool,
    /// Skip overwriting existing commands on the target (only add new ones)
    #[serde(default)]
    pub skip_existing_commands: bool,
    /// Sync MCP servers
    #[serde(default = "default_true")]
    pub sync_mcp_servers: bool,
    /// Sync preferences
    #[serde(default = "default_true")]
    pub sync_preferences: bool,
    /// Sync agents (subagents)
    #[serde(default = "default_true")]
    pub sync_agents: bool,
    /// Sync hooks (lifecycle events)
    #[serde(default = "default_true")]
    pub sync_hooks: bool,
    /// Sync instructions (CLAUDE.md → *.instructions.md)
    #[serde(default = "default_true")]
    pub sync_instructions: bool,
    /// Skip overwriting existing instructions on the target (only add new ones)
    #[serde(default)]
    pub skip_existing_instructions: bool,
    /// Include marketplace content (e.g. uninstalled plugins)
    #[serde(default)]
    pub include_marketplace: bool,
    /// Sync plugin assets (scripts, binaries, libraries that skills/hooks depend on)
    #[serde(default = "default_true")]
    pub sync_plugin_assets: bool,
    /// Ask before writing each new or changed item and write only the ones
    /// accepted. Needs an [`ItemDecider`] on the orchestrator
    /// ([`SyncOrchestrator::with_decider`]); without one, and not a dry run,
    /// [`SyncOrchestrator::sync`] refuses rather than write unasked. A dry
    /// run writes nothing, so it previews and never asks.
    #[serde(default)]
    pub interactive: bool,
    /// Exclude skills and assets from these plugins (e.g., ["phantom", "scry"]).
    /// Skills without a plugin origin are never excluded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exclude_plugins: Vec<String>,
    /// When true, plugin_assets includes the full plugin directory
    /// (skills, manifests) instead of only supplementary files.
    /// Used when the target needs a complete plugin mirror (e.g., Cursor).
    #[serde(default)]
    pub full_plugin_mirror: bool,
    /// Keep target files that a newer plugin version no longer ships, and
    /// flat skill copies the plugin mirror now carries, instead of removing them.
    #[serde(default)]
    pub keep_versions: bool,
}

impl Default for SyncParams {
    fn default() -> Self {
        Self {
            from: None,
            dry_run: false,
            force: false,
            sync_skills: true,
            sync_commands: true,
            skip_existing_commands: false,
            sync_mcp_servers: true,
            sync_preferences: true,
            sync_agents: true,
            sync_hooks: true,
            sync_instructions: true,
            skip_existing_instructions: false,
            include_marketplace: false,
            sync_plugin_assets: true,
            interactive: false,
            exclude_plugins: Vec::new(),
            full_plugin_mirror: false,
            keep_versions: false,
        }
    }
}

impl SyncParams {
    /// Every category off. A caller that syncs a narrow set starts here:
    /// [`Default`] turns every phase on, including ones added later.
    pub fn none() -> Self {
        Self {
            sync_commands: false,
            sync_skills: false,
            sync_mcp_servers: false,
            sync_preferences: false,
            sync_agents: false,
            sync_hooks: false,
            sync_instructions: false,
            sync_plugin_assets: false,
            ..Self::default()
        }
    }
}

impl SyncParams {
    /// Returns true if the given plugin name should be excluded from sync.
    pub fn is_plugin_excluded(&self, plugin_name: &str) -> bool {
        self.exclude_plugins
            .iter()
            .any(|excluded| excluded.eq_ignore_ascii_case(plugin_name))
    }
}

/// The plugins `SKRILLS_EXCLUDE_PLUGINS` leaves out of a sync: its
/// comma-separated names, for [`SyncParams::exclude_plugins`].
///
/// [`SyncOrchestrator::sync`] and the `sync_between` functions do not read the
/// variable, so that a caller can offer the person another list.
pub fn excluded_plugins() -> Vec<String> {
    std::env::var("SKRILLS_EXCLUDE_PLUGINS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

fn default_true() -> bool {
    true
}

mod gated;
mod items;
mod phases;
#[cfg(test)]
mod tests;

pub(crate) use items::*;

/// Orchestrates sync operations between agents.
pub struct SyncOrchestrator<S: AgentAdapter, T: AgentAdapter> {
    source: S,
    target: T,
    /// Where a `skrills cold-window` process in another process records an
    /// engaged kill switch; see [`crate::kill_switch_marker`].
    kill_switch_marker: Option<std::path::PathBuf>,
    /// Where each sync's pre-write snapshot goes; `None` takes none.
    /// [`SyncOrchestrator::new`] starts without one, so an orchestrator built
    /// by hand writes nothing outside the target unless asked; the
    /// [`sync_between`] family opts in to `~/.skrills/snapshots`.
    snapshot_root: Option<std::path::PathBuf>,
    /// Answers the per-item questions of an interactive sync.
    decider: Option<Arc<dyn ItemDecider>>,
    /// Where the per-target baselines and the resolution log live; `None`
    /// detects no conflicts and records nothing. [`SyncOrchestrator::new`]
    /// starts without one, for the reason `snapshot_root` does; the
    /// [`sync_between`] family opts in to `~/.skrills/sync-state`.
    state_root: Option<std::path::PathBuf>,
}

impl<S: AgentAdapter, T: AgentAdapter> SyncOrchestrator<S, T> {
    /// Creates a new orchestrator with source and target adapters. It
    /// consults the kill-switch marker at
    /// [`crate::kill_switch_marker::marker_path`].
    pub fn new(source: S, target: T) -> Self {
        Self {
            source,
            target,
            kill_switch_marker: crate::kill_switch_marker::marker_path(),
            snapshot_root: None,
            decider: None,
            state_root: None,
        }
    }

    /// Keeps the conflict baseline and resolution log under `root`. `None`
    /// keeps none.
    #[must_use]
    pub fn with_state_root(mut self, root: Option<std::path::PathBuf>) -> Self {
        self.state_root = root;
        self
    }

    /// [`Self::with_state_root`] at the per-user `~/.skrills/sync-state`.
    #[must_use]
    pub fn with_default_sync_state(self) -> Self {
        self.with_state_root(crate::conflict::default_root())
    }

    /// Lets `params.interactive` ask `decider` about each new or changed
    /// item before anything is written.
    #[must_use]
    pub fn with_decider(mut self, decider: Arc<dyn ItemDecider>) -> Self {
        self.decider = Some(decider);
        self
    }

    /// Consults the kill-switch marker at `path` instead of the per-user one;
    /// `None` consults none.
    #[must_use]
    pub fn with_kill_switch_marker(mut self, path: Option<std::path::PathBuf>) -> Self {
        self.kill_switch_marker = path;
        self
    }

    /// Snapshots what each non-dry-run sync overwrites or deletes under
    /// `root`, for `skrills sync-rollback`; `None` takes no snapshots.
    #[must_use]
    pub fn with_snapshot_root(mut self, root: Option<std::path::PathBuf>) -> Self {
        self.snapshot_root = root;
        self
    }

    /// [`Self::with_snapshot_root`] at [`crate::snapshot::default_root`].
    #[must_use]
    pub fn with_default_snapshots(self) -> Self {
        self.with_snapshot_root(crate::snapshot::default_root())
    }

    /// Performs the sync operation.
    ///
    /// Logs [`crate::adapters::traits::FieldSupport`] mismatches for observability but always delegates
    /// to the target adapter, adapters may implement creative mappings for
    /// fields they don't "natively" support (e.g., Copilot maps commands to
    /// prompts, Codex converts agents to skills).
    ///
    /// With `params.interactive`, every question is asked before the first
    /// write, so cancelling writes none of the target's items. The target's
    /// config root and its lock file may already have been created.
    pub fn sync(&self, params: &SyncParams) -> Result<SyncReport> {
        // A dry run writes nothing, so there is nothing to confirm.
        let decider = if params.interactive && !params.dry_run {
            let Some(decider) = self.decider.as_deref() else {
                bail!("interactive sync needs an item decider; nothing was written");
            };
            Some(decider)
        } else {
            None
        };

        // A `skrills cold-window` in another process may have engaged its
        // kill switch (FR12). A dry run writes nothing, so it still runs.
        if !params.dry_run {
            crate::kill_switch_marker::ensure_not_engaged(self.kill_switch_marker.as_deref())?;
        }

        // Held for the whole run: the phases read, merge and rewrite shared
        // config files, and a second sync into the same target in between
        // would lose one of the updates. A dry run writes nothing.
        let _lock = if params.dry_run {
            None
        } else {
            Some(lock_target(&self.target.config_root())?)
        };

        // After the checks above so a refused sync leaves no snapshot, and
        // after the lock so the prior state is read once no other sync can
        // change it. A caller that already holds a session, such as
        // `sync-all` covering every target, gets one snapshot for the lot.
        let _snapshot = match (&self.snapshot_root, params.dry_run) {
            (Some(root), false) => crate::snapshot::begin_unless_active(root),
            _ => None,
        };
        // No session now means none was running and none could be started.
        let unsnapshotted = match (&self.snapshot_root, params.dry_run) {
            (Some(root), false) if !crate::write_session::is_active() => Some(format!(
                "This sync was not snapshotted (no snapshot could be started under {}), so \
                 `skrills sync-rollback` cannot undo it",
                root.display()
            )),
            _ => None,
        };

        // Read once, before any phase writes, so every pass compares against
        // the state the last sync left.
        let ledger = Ledger::load(
            self.state_root.as_deref(),
            crate::conflict::target_key(self.target.name(), &self.target.config_root()),
        );
        let notes: Vec<&str> = unsnapshotted
            .as_deref()
            .into_iter()
            .chain(ledger.warning())
            .collect();
        let Some(decider) = decider else {
            return self.run_phases(params, &Gate::off(), &ledger, &notes);
        };
        let book = DecisionBook::default();
        drop(self.run_phases(params, &Gate::collect(decider, &book), &ledger, &notes)?);
        self.run_phases(params, &Gate::apply(&book), &ledger, &notes)
    }
}

/// Runs a sync between two named platforms using `create_adapter`.
///
/// This avoids the combinatorial match arm explosion that occurs when each
/// (from, to) pair is constructed explicitly.
pub fn sync_between(
    from: crate::Platform,
    to: crate::Platform,
    params: &SyncParams,
) -> Result<SyncReport> {
    sync_between_endpoints(&from.into(), &to.into(), params)
}

/// [`sync_between`] that answers `params.interactive` with `decider`.
pub fn sync_between_with_decider(
    from: crate::Platform,
    to: crate::Platform,
    params: &SyncParams,
    decider: Arc<dyn ItemDecider>,
) -> Result<SyncReport> {
    sync_between_endpoints_with_decider(&from.into(), &to.into(), params, decider)
}

/// [`sync_between`] for endpoints, which may be configured adapters.
pub fn sync_between_endpoints(
    from: &crate::SyncEndpoint,
    to: &crate::SyncEndpoint,
    params: &SyncParams,
) -> Result<SyncReport> {
    let source = create_endpoint_source_adapter(from, params)?;
    let target = create_endpoint_adapter(to)?;
    SyncOrchestrator::new(source, target)
        .with_default_snapshots()
        .with_default_sync_state()
        .sync(params)
}

/// [`sync_between_endpoints`] that answers `params.interactive` with `decider`.
pub fn sync_between_endpoints_with_decider(
    from: &crate::SyncEndpoint,
    to: &crate::SyncEndpoint,
    params: &SyncParams,
    decider: Arc<dyn ItemDecider>,
) -> Result<SyncReport> {
    let source = create_endpoint_source_adapter(from, params)?;
    let target = create_endpoint_adapter(to)?;
    SyncOrchestrator::new(source, target)
        .with_default_snapshots()
        .with_default_sync_state()
        .with_decider(decider)
        .sync(params)
}

/// [`create_adapter`] for an endpoint. A custom name that is not configured,
/// or whose file is invalid, is an error that says what exists or what is
/// wrong, before anything is read or written.
pub fn create_endpoint_adapter(endpoint: &crate::SyncEndpoint) -> Result<Box<dyn AgentAdapter>> {
    match endpoint {
        crate::SyncEndpoint::Builtin(platform) => create_adapter(*platform),
        crate::SyncEndpoint::Custom(name) => {
            let home = crate::adapter_config::user_home()?;
            let config = crate::adapter_config::load_adapter(name, &home)?;
            Ok(Box::new(crate::adapters::ConfigAdapter::new(config)))
        }
    }
}

/// [`create_source_adapter`] for an endpoint.
pub fn create_endpoint_source_adapter(
    endpoint: &crate::SyncEndpoint,
    params: &SyncParams,
) -> Result<Box<dyn AgentAdapter>> {
    match endpoint {
        crate::SyncEndpoint::Builtin(platform) => create_source_adapter(*platform, params),
        crate::SyncEndpoint::Custom(_) => create_endpoint_adapter(endpoint),
    }
}

/// [`create_adapter`] for the side being read. A Claude source reads the
/// directory `SKRILLS_MIRROR_SOURCE` names, when it is set, for everything
/// but MCP servers, which stay the ones in the user's `~/.claude.json`. It
/// also reads marketplace skills when `params.include_marketplace` asks for
/// them, as it already does for commands.
pub fn create_source_adapter(
    platform: crate::Platform,
    params: &SyncParams,
) -> Result<Box<dyn AgentAdapter>> {
    if platform == crate::Platform::Claude {
        return Ok(Box::new(
            crate::adapters::ClaudeAdapter::for_mirror_source()?
                .with_marketplace_skills(params.include_marketplace),
        ));
    }
    create_adapter(platform)
}

/// Syncs the skills under `claude_root` into `home/.agents/skills`, the
/// directory Codex loads user skills from, with `include_marketplace` adding
/// skills of marketplace plugins that are not installed. Skills of the
/// [`excluded_plugins`] stay behind.
///
/// Commands, MCP servers and the rest are left to [`sync_between`]; this is
/// the skills-only direction `sync`, `mirror` and `setup` run.
pub fn sync_claude_skills_to_codex(
    claude_root: &std::path::Path,
    home: &std::path::Path,
    include_marketplace: bool,
    dry_run: bool,
) -> Result<SyncReport> {
    let source = crate::adapters::ClaudeAdapter::with_root(claude_root.to_path_buf())
        .with_marketplace_skills(include_marketplace);
    let target = crate::adapters::CodexAdapter::with_home(home);
    let params = SyncParams {
        from: Some("claude".to_string()),
        dry_run,
        sync_skills: true,
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_plugin_assets: false,
        include_marketplace,
        exclude_plugins: excluded_plugins(),
        ..Default::default()
    };
    SyncOrchestrator::new(source, target)
        .with_snapshot_root(Some(home.join(".skrills").join("snapshots")))
        .sync(&params)
}

/// Creates an adapter for the given platform name.
///
/// Returns a boxed `AgentAdapter` for the specified platform.
pub fn create_adapter(platform: crate::Platform) -> Result<Box<dyn AgentAdapter>> {
    use crate::Platform;
    Ok(match platform {
        Platform::Claude => Box::new(crate::adapters::ClaudeAdapter::new()?),
        Platform::Codex => Box::new(crate::adapters::CodexAdapter::new()?),
        Platform::Copilot => Box::new(crate::adapters::CopilotAdapter::new()?),
        Platform::Cursor => Box::new(crate::adapters::CursorAdapter::new()?),
    })
}
