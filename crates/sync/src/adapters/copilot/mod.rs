//! Copilot adapter for reading/writing Copilot CLI configuration.
//!
//! ## Path Resolution
//!
//! The directory Copilot CLI reads:
//! 1. `COPILOT_HOME`, when set
//! 2. An existing XDG `copilot` directory (`$XDG_CONFIG_HOME/copilot`, or
//!    `~/.config/copilot` off macOS), kept so earlier syncs are not orphaned
//! 3. `~/.copilot`
//!
//! ## Key differences from Codex:
//! - MCP servers: Stored in `mcp-config.json` (NOT in `config.json`)
//! - Preferences: Stored in `config.json`, must preserve security fields
//! - Skills: Same format as Codex (`skills/<name>/SKILL.md`)
//! - Commands: Stored as prompt files (`prompts/<name>.prompt.md`)
//! - No config.toml feature flag management

mod agents;
mod commands;
mod mcp;
mod paths;
mod skills;
mod utils;

#[cfg(test)]
mod tests;

use super::json_config;
use super::traits::{AgentAdapter, FieldSupport};
use crate::common::{Command, McpServer, Preferences};
use crate::report::WriteReport;
use crate::Result;
use std::collections::HashMap;
use std::path::PathBuf;

/// The file Copilot CLI reads its MCP servers from, in the Copilot directory
/// `root`.
pub fn copilot_mcp_config_path(root: &std::path::Path) -> PathBuf {
    paths::mcp_config_path(root)
}

/// Adapter for GitHub Copilot CLI configuration.
pub struct CopilotAdapter {
    root: PathBuf,
    kill_switch: Option<skrills_snapshot::KillSwitch>,
}

impl CopilotAdapter {
    /// Creates a new CopilotAdapter rooted where Copilot CLI reads (see the
    /// module docs for the lookup).
    pub fn new() -> Result<Self> {
        let root = paths::resolve_config_root()?;
        Ok(Self {
            root,
            kill_switch: None,
        })
    }

    /// Creates a CopilotAdapter with a custom root (for testing).
    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            kill_switch: None,
        }
    }

    /// Attach a [`KillSwitch`](skrills_snapshot::KillSwitch) so that mutating
    /// operations refuse with [`SyncError::KillSwitchEngaged`](crate::SyncError)
    /// when the cold-window engine has engaged it (FR12).
    #[must_use]
    pub fn with_kill_switch(mut self, switch: skrills_snapshot::KillSwitch) -> Self {
        self.kill_switch = Some(switch);
        self
    }

    /// Resolves the configuration root following XDG Base Directory Specification.
    /// Exposed for testing.
    #[cfg(test)]
    fn resolve_config_root() -> Result<PathBuf> {
        paths::resolve_config_root()
    }
}

// Note: We intentionally do not implement Default for CopilotAdapter because
// construction requires home directory resolution which can fail. Use
// CopilotAdapter::new() or CopilotAdapter::with_root() instead.

impl AgentAdapter for CopilotAdapter {
    fn decision_scope(&self, kind: crate::decision::ItemKind) -> crate::decision::DecisionScope {
        use crate::decision::{DecisionScope, ItemKind};
        match kind {
            ItemKind::Command | ItemKind::Agent | ItemKind::Instruction | ItemKind::McpServer => {
                DecisionScope::PerItem
            }
            _ => DecisionScope::WholeCategory,
        }
    }

    fn name(&self) -> &str {
        "copilot"
    }

    fn config_root(&self) -> PathBuf {
        self.root.clone()
    }

    fn read_support(&self) -> FieldSupport {
        FieldSupport {
            // Commands are read from and written to prompt files (`*.prompt.md`),
            // the closest Copilot has; the orchestrator skips a `false` field.
            commands: true,
            mcp_servers: true,
            preferences: true,
            skills: true,
            hooks: false,         // Copilot doesn't support hooks
            agents: true,         // Copilot supports custom agents in ~/.copilot/agents/
            instructions: true,   // Copilot supports *.instructions.md files
            plugin_assets: false, // Copilot doesn't support plugin assets
        }
    }

    /// Copilot is symmetric: every artifact it reads it also writes.
    fn write_support(&self) -> FieldSupport {
        self.read_support()
    }

    fn read_commands(&self, include_marketplace: bool) -> Result<Vec<Command>> {
        commands::read_commands(&self.root, include_marketplace)
    }

    fn read_mcp_servers(&self) -> Result<HashMap<String, McpServer>> {
        mcp::read_mcp_servers(&self.root)
    }

    fn read_preferences(&self) -> Result<Preferences> {
        json_config::read_preferences(&paths::config_path(&self.root))
    }

    fn read_skills(&self) -> Result<Vec<Command>> {
        skills::read_skills(&self.root)
    }

    fn write_commands(&self, commands: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        commands::write_commands(&self.root, commands)
    }

    fn write_mcp_servers(&self, servers: &HashMap<String, McpServer>) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        mcp::write_mcp_servers(&self.root, servers)
    }

    fn write_preferences(&self, prefs: &Preferences) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        // Only `model` is set; every other key (`trusted_folders`,
        // `allowed_urls`, `denied_urls`, ...) is preserved.
        json_config::write_model(&paths::config_path(&self.root), prefs.model.as_deref())
    }

    fn write_skills(&self, skills: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        crate::adapters::utils::write_skill_dirs(&paths::skills_dir(&self.root), skills)
    }

    fn read_hooks(&self) -> Result<Vec<Command>> {
        // Copilot does not support hooks
        Ok(Vec::new())
    }

    fn read_agents(&self) -> Result<Vec<Command>> {
        agents::read_agents(&self.root)
    }

    fn write_hooks(&self, _hooks: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        // Copilot does not support hooks
        Ok(WriteReport::default())
    }

    fn write_agents(&self, agents: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        agents::write_agents(&self.root, agents)
    }

    fn read_instructions(&self) -> Result<Vec<Command>> {
        agents::read_instructions(&self.root)
    }

    fn write_instructions(&self, instructions: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        agents::write_instructions(&self.root, instructions)
    }
}
