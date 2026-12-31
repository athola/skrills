//! The one adapter behind every `~/.skrills/adapters/<name>.toml`.
//!
//! Formats match Claude's, the tool whose layout is plain markdown: commands
//! and agents are `<name>.md` files copied byte for byte, a skill is
//! `<name>/SKILL.md` plus its companion files, instructions are a
//! skrills-managed block in one markdown file, and MCP servers are entries
//! in a JSON object under a configurable key (written in Claude's dialect).
//! Only the kinds the config names are supported.

use super::claude::instructions::{read_instructions_at, write_instructions_at};
use super::json_config::{self, Dialect};
use super::traits::{AgentAdapter, FieldSupport};
use super::utils::{
    collect_module_files, entries, read_command, read_markdown_dir, skill_md_in,
    write_markdown_dir, write_skill_dirs,
};
use crate::adapter_config::{AdapterConfig, McpLocation};
use crate::common::{Command, McpServer, Preferences};
use crate::report::WriteReport;
use crate::Result;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// An adapter described by an [`AdapterConfig`].
#[derive(Debug, Clone)]
pub struct ConfigAdapter {
    config: AdapterConfig,
}

impl ConfigAdapter {
    /// Wraps a validated config.
    pub fn new(config: AdapterConfig) -> Self {
        Self { config }
    }

    /// Merges `servers` into the document at `mcp`, which the caller writes
    /// or, for a preview, drops.
    fn merge_mcp_servers(
        &self,
        mcp: &McpLocation,
        servers: &HashMap<String, McpServer>,
    ) -> Result<(serde_json::Value, WriteReport)> {
        let mut document = json_config::load_object(&mcp.path)?;
        // An entry this adapter cannot read back looks absent to the
        // conflict check and the interactive diff, so merging over it would
        // replace settings sync does not carry without anyone seeing them.
        let mut carried = servers.clone();
        let mut warnings = Vec::new();
        for (name, reason) in json_config::undecodable_servers(&document, &mcp.servers_key) {
            if carried.remove(&name).is_some() {
                warnings.push(format!(
                    "Left MCP server `{name}` in {} as it was: sync cannot read it ({reason})",
                    mcp.path.display()
                ));
            }
        }
        let mut report = json_config::merge_servers_at(
            &mut document,
            &mcp.servers_key,
            &carried,
            Dialect::Claude,
            self.config.name(),
        )?;
        report.warnings.extend(warnings);
        Ok((document, report))
    }
}

/// The `<name>.md` items of a directory the config may not name.
fn read_configured_dir(dir: Option<&Path>) -> Result<Vec<Command>> {
    dir.map_or_else(|| Ok(Vec::new()), |dir| read_markdown_dir(dir, |_| None))
}

/// [`write_markdown_dir`] for a directory the config may not name.
fn write_configured_dir(dir: Option<&Path>, documents: &[Command]) -> Result<WriteReport> {
    dir.map_or_else(
        || Ok(WriteReport::default()),
        |dir| write_markdown_dir(dir, documents),
    )
}

impl AgentAdapter for ConfigAdapter {
    fn name(&self) -> &str {
        self.config.name()
    }

    fn config_root(&self) -> PathBuf {
        self.config.root().to_path_buf()
    }

    fn read_support(&self) -> FieldSupport {
        FieldSupport {
            skills: self.config.skills_dir().is_some(),
            commands: self.config.commands_dir().is_some(),
            agents: self.config.agents_dir().is_some(),
            instructions: self.config.instructions_file().is_some(),
            mcp_servers: self.config.mcp().is_some(),
            ..FieldSupport::default()
        }
    }

    fn write_support(&self) -> FieldSupport {
        self.read_support()
    }

    fn read_commands(&self, _include_marketplace: bool) -> Result<Vec<Command>> {
        read_configured_dir(self.config.commands_dir())
    }

    fn read_mcp_servers(&self) -> Result<HashMap<String, McpServer>> {
        match self.config.mcp() {
            Some(mcp) => json_config::read_servers_at(&mcp.path, &mcp.servers_key),
            None => Ok(HashMap::new()),
        }
    }

    fn read_preferences(&self) -> Result<Preferences> {
        Ok(Preferences::default())
    }

    fn read_skills(&self) -> Result<Vec<Command>> {
        let Some(dir) = self.config.skills_dir() else {
            return Ok(Vec::new());
        };
        Ok(entries(dir, std::fs::FileType::is_dir)?
            .into_iter()
            .filter_map(|(name, folder)| {
                let skill = read_command(name, &skill_md_in(&folder)?)?;
                Some(Command {
                    modules: collect_module_files(&folder),
                    ..skill
                })
            })
            .collect())
    }

    fn read_hooks(&self) -> Result<Vec<Command>> {
        Ok(Vec::new())
    }

    fn read_agents(&self) -> Result<Vec<Command>> {
        read_configured_dir(self.config.agents_dir())
    }

    fn read_instructions(&self) -> Result<Vec<Command>> {
        match self.config.instructions_file() {
            Some(path) => read_instructions_at(path),
            None => Ok(Vec::new()),
        }
    }

    fn write_commands(&self, commands: &[Command]) -> Result<WriteReport> {
        write_configured_dir(self.config.commands_dir(), commands)
    }

    fn write_mcp_servers(&self, servers: &HashMap<String, McpServer>) -> Result<WriteReport> {
        let Some(mcp) = self.config.mcp() else {
            return Ok(WriteReport::default());
        };
        let (document, report) = self.merge_mcp_servers(mcp, servers)?;
        if report.written > 0 {
            json_config::write_json_config(&mcp.path, &document)?;
        }
        Ok(report)
    }

    /// The real merge without the write, so an entry it leaves alone is not
    /// counted as a change.
    fn preview_mcp_servers(
        &self,
        servers: &HashMap<String, McpServer>,
        _current: &HashMap<String, McpServer>,
    ) -> Result<WriteReport> {
        let Some(mcp) = self.config.mcp() else {
            return Ok(WriteReport::default());
        };
        Ok(self.merge_mcp_servers(mcp, servers)?.1)
    }

    fn write_preferences(&self, _prefs: &Preferences) -> Result<WriteReport> {
        Ok(WriteReport::default())
    }

    fn write_skills(&self, skills: &[Command]) -> Result<WriteReport> {
        match self.config.skills_dir() {
            Some(dir) => write_skill_dirs(dir, skills),
            None => Ok(WriteReport::default()),
        }
    }

    fn write_hooks(&self, _hooks: &[Command]) -> Result<WriteReport> {
        Ok(WriteReport::default())
    }

    fn write_agents(&self, agents: &[Command]) -> Result<WriteReport> {
        write_configured_dir(self.config.agents_dir(), agents)
    }

    fn write_instructions(&self, instructions: &[Command]) -> Result<WriteReport> {
        match self.config.instructions_file() {
            Some(path) => write_instructions_at(path, instructions),
            None => Ok(WriteReport::default()),
        }
    }
}
