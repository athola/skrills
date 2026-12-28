//! Trait definition for agent adapters.

use crate::common::{Command, CommonConfig, McpServer, PluginAsset, Preferences};
use crate::report::WriteReport;
use crate::Result;
use std::collections::HashMap;
use std::path::PathBuf;

/// Describes which fields an adapter supports for sync.
#[derive(Debug, Clone, Default)]
pub struct FieldSupport {
    pub commands: bool,
    pub mcp_servers: bool,
    pub preferences: bool,
    pub skills: bool,
    pub hooks: bool,
    pub agents: bool,
    pub instructions: bool,
    pub plugin_assets: bool,
}

/// How a plugin mirror treats files a newer plugin version no longer ships.
#[derive(Debug, Clone, Copy, Default)]
pub struct MirrorOptions {
    /// Leave those files in place instead of removing them; a later sync
    /// without this flag still removes them.
    pub keep_versions: bool,
}

#[cfg(test)]
use mockall::automock;

/// Adapter for reading and writing configuration for a specific agent.
#[cfg_attr(test, automock)]
pub trait AgentAdapter: Send + Sync {
    /// Agent identifier (e.g., "claude", "codex")
    fn name(&self) -> &str;

    /// Root configuration directory (e.g., ~/.claude, ~/.codex)
    fn config_root(&self) -> PathBuf;

    /// What this adapter can read, as a sync *source*.
    ///
    /// Required, with no direction-agnostic fallback: an adapter that
    /// implements one direction of an artifact and not the other would
    /// otherwise inherit a `true` for the direction it cannot do.
    ///
    /// Only `plugin_assets: false` gates the sync on the source side. There
    /// the reader is absent and the trait default returns an empty result,
    /// which is indistinguishable from "the source genuinely had none". The
    /// other seven readers exist on every adapter, so those flags are
    /// informational.
    fn read_support(&self) -> FieldSupport;

    /// What this adapter can write, as a sync *target*.
    ///
    /// A symmetric adapter delegates: `fn write_support(&self) -> FieldSupport
    /// { self.read_support() }`.
    ///
    /// Every field gates the sync: for a `false` field the orchestrator skips
    /// the phase and records [`SkipReason::UnsupportedField`](crate::report::SkipReason)
    /// instead of calling a writer that would report a successful write of
    /// nothing. Declare `true` for anything the writer maps, even loosely.
    fn write_support(&self) -> FieldSupport;

    // --- Read operations ---

    /// Read slash commands from native format
    fn read_commands(&self, include_marketplace: bool) -> Result<Vec<Command>>;

    /// Read MCP server configurations from native format
    fn read_mcp_servers(&self) -> Result<HashMap<String, McpServer>>;

    /// Read preferences from native format
    fn read_preferences(&self) -> Result<Preferences>;

    /// Read skills from native format
    fn read_skills(&self) -> Result<Vec<Command>>;

    /// Read hooks from native format
    fn read_hooks(&self) -> Result<Vec<Command>>;

    /// Read agents from native format
    fn read_agents(&self) -> Result<Vec<Command>>;

    /// Read instructions from native format (e.g., CLAUDE.md, *.instructions.md)
    fn read_instructions(&self) -> Result<Vec<Command>>;

    /// Read plugin assets (scripts, binaries, libraries) from plugin cache.
    ///
    /// When `full_mirror` is true, includes skills, manifests, and all plugin
    /// contents, used when the target needs a complete plugin copy (e.g., Cursor).
    /// Default implementation returns empty, only adapters with a plugin cache
    /// (like Claude) need to override this.
    fn read_plugin_assets(&self, _full_mirror: bool) -> Result<Vec<PluginAsset>> {
        Ok(vec![])
    }

    /// Read complete configuration
    fn read_all(&self) -> Result<CommonConfig> {
        Ok(CommonConfig {
            commands: self.read_commands(false)?,
            mcp_servers: self.read_mcp_servers()?,
            preferences: self.read_preferences()?,
            skills: self.read_skills()?,
            hooks: self.read_hooks()?,
            agents: self.read_agents()?,
            instructions: self.read_instructions()?,
            plugin_assets: self.read_plugin_assets(false)?,
        })
    }

    // --- Write operations ---

    /// Write commands to native format
    fn write_commands(&self, commands: &[Command]) -> Result<WriteReport>;

    /// Write MCP servers to native format
    fn write_mcp_servers(&self, servers: &HashMap<String, McpServer>) -> Result<WriteReport>;

    /// Write preferences to native format
    fn write_preferences(&self, prefs: &Preferences) -> Result<WriteReport>;

    /// Write skills to native format
    fn write_skills(&self, skills: &[Command]) -> Result<WriteReport>;

    /// Write hooks to native format
    fn write_hooks(&self, hooks: &[Command]) -> Result<WriteReport>;

    /// Write agents to native format
    fn write_agents(&self, agents: &[Command]) -> Result<WriteReport>;

    /// Write instructions to native format (e.g., CLAUDE.md, *.instructions.md)
    fn write_instructions(&self, instructions: &[Command]) -> Result<WriteReport>;

    /// Write plugin assets (scripts, binaries, libraries) to target location.
    ///
    /// Default implementation is a no-op, only adapters that support plugin
    /// assets (like Cursor, which mirrors the Claude plugin cache) need to
    /// override this.
    fn write_plugin_assets(&self, _assets: &[PluginAsset]) -> Result<WriteReport> {
        Ok(WriteReport::default())
    }

    /// Removes the flat skill folders named in `folders`, skills a plugin
    /// mirror now carries, when sync wrote them. With `dry_run` only names them
    /// in warnings.
    fn remove_flat_skill_copies(&self, _folders: &[String], _dry_run: bool) -> Result<WriteReport> {
        Ok(WriteReport::default())
    }

    /// Folder names of the plugin skills this target can load from a mirrored
    /// or imported plugin, counting what writing `pending` would add. A flat
    /// copy outside this set may be the only one, so it is kept: a target
    /// that cannot tell keeps the default, no names.
    fn mirrored_skill_folders(
        &self,
        _pending: &[PluginAsset],
    ) -> std::collections::HashSet<String> {
        std::collections::HashSet::new()
    }

    /// Removes the folders an older skrills release wrote for `skills`, given
    /// as `(skill name, folder it is written to now)`, under the names that
    /// release used. With `dry_run` only names them in warnings. Only a target
    /// whose folder naming changed overrides this.
    fn remove_legacy_skill_folders(
        &self,
        _skills: &[(String, String)],
        _dry_run: bool,
    ) -> Result<WriteReport> {
        Ok(WriteReport::default())
    }

    /// Removes the copies an older skrills release made of the agents named
    /// in `agents` in a location this target no longer writes. With `dry_run`
    /// only names them in warnings. Only a target whose agent location moved
    /// overrides this.
    fn remove_legacy_agent_copies(
        &self,
        _agents: &[String],
        _dry_run: bool,
    ) -> Result<WriteReport> {
        Ok(WriteReport::default())
    }

    /// The `plugin@marketplace` ids of the Claude Code plugins this target
    /// loads on its own. Syncing their items as well makes a second copy.
    fn plugins_loaded_natively(&self) -> std::collections::HashSet<String> {
        std::collections::HashSet::new()
    }

    /// Removes the earlier flat copy of each of `items` (commands or agents
    /// of a plugin the target loads on its own) whose file still holds what
    /// the writer would write for it now; anything else is kept. With
    /// `dry_run` only names them in warnings.
    fn remove_copies_loaded_natively(
        &self,
        _kind: crate::decision::ItemKind,
        _items: &[Command],
        _dry_run: bool,
    ) -> Result<WriteReport> {
        Ok(WriteReport::default())
    }

    /// [`write_plugin_assets`](Self::write_plugin_assets) with removal policy.
    /// The default ignores `options`: only a writer that removes superseded
    /// files has anything to keep.
    fn write_plugin_assets_with(
        &self,
        assets: &[PluginAsset],
        _options: &MirrorOptions,
    ) -> Result<WriteReport> {
        self.write_plugin_assets(assets)
    }

    /// Previews [`write_plugin_assets`](Self::write_plugin_assets) for a dry run.
    ///
    /// The default only counts the batch, which is all a purely additive writer
    /// can do. An adapter whose writer also deletes overrides this so a dry run
    /// names what would go: Cursor prunes the mirrors of plugins that left the
    /// batch, and `--dry-run` has to show that before it happens.
    fn preview_plugin_assets(&self, assets: &[PluginAsset]) -> Result<WriteReport> {
        Ok(WriteReport {
            written: assets.len(),
            ..WriteReport::default()
        })
    }

    /// Previews [`write_skills`](Self::write_skills) for a dry run.
    ///
    /// The default compares each skill with what [`read_skills`](Self::read_skills)
    /// returns under the same name. An adapter whose writer renames or rewrites
    /// skills (Codex sets `name:` to the folder) overrides this, or a dry run
    /// after a real sync reports changes that a sync would not make.
    fn preview_skills(&self, skills: &[Command]) -> Result<WriteReport> {
        Ok(crate::orchestrator::preview_skill_items(skills, || {
            self.read_skills()
        }))
    }

    /// Previews [`write_mcp_servers`](Self::write_mcp_servers) for a dry run.
    /// `current` is what [`read_mcp_servers`](Self::read_mcp_servers) returned.
    ///
    /// An adapter whose writer skips servers its tool cannot express (Codex)
    /// overrides this, or a dry run counts servers a sync would not write.
    fn preview_mcp_servers(
        &self,
        servers: &HashMap<String, McpServer>,
        current: &HashMap<String, McpServer>,
    ) -> Result<WriteReport> {
        Ok(crate::orchestrator::preview_servers(servers, current))
    }

    /// Whether an interactive sync may ask about `kind` one item at a time.
    ///
    /// A rejected item is left out of the batch, which is only safe when the
    /// writer leaves absent items as they are. A target that sweeps or
    /// rewrites them (merged blocks, stale copies) keeps the default: one
    /// question for the whole category, and a rejection skips the category's
    /// writer entirely. An adapter opts a category in only after
    /// `tests/interactive_round_trip.rs` covers it.
    fn decision_scope(&self, _kind: crate::decision::ItemKind) -> crate::decision::DecisionScope {
        crate::decision::DecisionScope::WholeCategory
    }
}

/// Blanket impl so `Box<dyn AgentAdapter>` can be used with `SyncOrchestrator`.
impl AgentAdapter for Box<dyn AgentAdapter> {
    fn name(&self) -> &str {
        (**self).name()
    }
    fn config_root(&self) -> PathBuf {
        (**self).config_root()
    }
    fn read_support(&self) -> FieldSupport {
        (**self).read_support()
    }

    fn write_support(&self) -> FieldSupport {
        (**self).write_support()
    }
    fn read_commands(&self, include_marketplace: bool) -> Result<Vec<Command>> {
        (**self).read_commands(include_marketplace)
    }
    fn read_mcp_servers(&self) -> Result<HashMap<String, McpServer>> {
        (**self).read_mcp_servers()
    }
    fn read_preferences(&self) -> Result<Preferences> {
        (**self).read_preferences()
    }
    fn read_skills(&self) -> Result<Vec<Command>> {
        (**self).read_skills()
    }
    fn read_hooks(&self) -> Result<Vec<Command>> {
        (**self).read_hooks()
    }
    fn read_agents(&self) -> Result<Vec<Command>> {
        (**self).read_agents()
    }
    fn read_instructions(&self) -> Result<Vec<Command>> {
        (**self).read_instructions()
    }
    fn read_plugin_assets(&self, full_mirror: bool) -> Result<Vec<PluginAsset>> {
        (**self).read_plugin_assets(full_mirror)
    }
    fn write_commands(&self, commands: &[Command]) -> Result<WriteReport> {
        (**self).write_commands(commands)
    }
    fn write_mcp_servers(&self, servers: &HashMap<String, McpServer>) -> Result<WriteReport> {
        (**self).write_mcp_servers(servers)
    }
    fn write_preferences(&self, prefs: &Preferences) -> Result<WriteReport> {
        (**self).write_preferences(prefs)
    }
    fn write_skills(&self, skills: &[Command]) -> Result<WriteReport> {
        (**self).write_skills(skills)
    }
    fn write_hooks(&self, hooks: &[Command]) -> Result<WriteReport> {
        (**self).write_hooks(hooks)
    }
    fn write_agents(&self, agents: &[Command]) -> Result<WriteReport> {
        (**self).write_agents(agents)
    }
    fn write_instructions(&self, instructions: &[Command]) -> Result<WriteReport> {
        (**self).write_instructions(instructions)
    }
    fn write_plugin_assets(&self, assets: &[PluginAsset]) -> Result<WriteReport> {
        (**self).write_plugin_assets(assets)
    }
    fn write_plugin_assets_with(
        &self,
        assets: &[PluginAsset],
        options: &MirrorOptions,
    ) -> Result<WriteReport> {
        (**self).write_plugin_assets_with(assets, options)
    }
    fn remove_flat_skill_copies(&self, folders: &[String], dry_run: bool) -> Result<WriteReport> {
        (**self).remove_flat_skill_copies(folders, dry_run)
    }
    fn mirrored_skill_folders(&self, pending: &[PluginAsset]) -> std::collections::HashSet<String> {
        (**self).mirrored_skill_folders(pending)
    }
    fn remove_legacy_skill_folders(
        &self,
        skills: &[(String, String)],
        dry_run: bool,
    ) -> Result<WriteReport> {
        (**self).remove_legacy_skill_folders(skills, dry_run)
    }
    fn remove_legacy_agent_copies(&self, agents: &[String], dry_run: bool) -> Result<WriteReport> {
        (**self).remove_legacy_agent_copies(agents, dry_run)
    }
    fn plugins_loaded_natively(&self) -> std::collections::HashSet<String> {
        (**self).plugins_loaded_natively()
    }
    fn remove_copies_loaded_natively(
        &self,
        kind: crate::decision::ItemKind,
        items: &[Command],
        dry_run: bool,
    ) -> Result<WriteReport> {
        (**self).remove_copies_loaded_natively(kind, items, dry_run)
    }
    fn preview_plugin_assets(&self, assets: &[PluginAsset]) -> Result<WriteReport> {
        (**self).preview_plugin_assets(assets)
    }
    fn preview_skills(&self, skills: &[Command]) -> Result<WriteReport> {
        (**self).preview_skills(skills)
    }
    fn preview_mcp_servers(
        &self,
        servers: &HashMap<String, McpServer>,
        current: &HashMap<String, McpServer>,
    ) -> Result<WriteReport> {
        (**self).preview_mcp_servers(servers, current)
    }
    fn decision_scope(&self, kind: crate::decision::ItemKind) -> crate::decision::DecisionScope {
        (**self).decision_scope(kind)
    }
}
