//! Agent discovery and writing for the Claude adapter.
//!
//! Walks `~/.claude/agents/` and the plugins cache, keeping the
//! most recently modified version per agent name.

use crate::adapters::utils::write_markdown_dir;
use crate::common::Command;
use crate::report::WriteReport;
use crate::Result;

use super::plugin_cache::newest_markdown_items;
use super::ClaudeAdapter;

pub(super) fn read_agents_impl(adapter: &ClaudeAdapter) -> Result<Vec<Command>> {
    Ok(newest_markdown_items(
        &adapter.agents_dir(),
        &adapter.config_root_ref().join("plugins/cache"),
        "agents",
    ))
}

pub(super) fn write_agents_impl(
    adapter: &ClaudeAdapter,
    agents: &[Command],
) -> Result<WriteReport> {
    write_markdown_dir(&adapter.agents_dir(), agents)
}
