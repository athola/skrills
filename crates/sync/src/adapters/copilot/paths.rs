//! Path resolution utilities for Copilot adapter.

use crate::Result;
use anyhow::Context;
use std::path::PathBuf;

#[cfg(test)]
pub(crate) use skrills_discovery::choose_copilot_root as choose_config_root;

/// Resolves the directory Copilot CLI reads. Discovery uses the same lookup,
/// so what sync writes is found again.
pub fn resolve_config_root() -> Result<PathBuf> {
    let home = dirs::home_dir().context("Could not determine home directory")?;
    Ok(skrills_discovery::copilot_config_root(&home))
}

/// Returns the skills directory path.
pub fn skills_dir(root: &std::path::Path) -> PathBuf {
    root.join("skills")
}

/// Returns the agents directory path.
pub fn agents_dir(root: &std::path::Path) -> PathBuf {
    root.join("agents")
}

/// Returns the prompts directory path.
pub fn prompts_dir(root: &std::path::Path) -> PathBuf {
    root.join("prompts")
}

/// Returns the instructions directory path.
pub fn instructions_dir(root: &std::path::Path) -> PathBuf {
    root.join("instructions")
}

/// Path to MCP server configuration (separate from main config).
pub fn mcp_config_path(root: &std::path::Path) -> PathBuf {
    root.join("mcp-config.json")
}

/// Path to preferences/settings (model, security fields).
pub fn config_path(root: &std::path::Path) -> PathBuf {
    root.join("config.json")
}
