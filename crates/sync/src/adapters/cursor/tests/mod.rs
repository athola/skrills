//! Integration tests for the Cursor adapter.

use super::*;
use crate::adapters::traits::AgentAdapter;
use crate::adapters::utils::test_helpers::make_command;
use crate::common::{McpServer, McpTransport, ModuleFile};
use tempfile::TempDir;

mod agent_writes;
mod claude_import;
mod items;
mod legacy_skills;
mod mcp_config;
mod mirror_layout;
mod mirror_ownership;
mod plugin_assets;
mod plugin_hooks;
mod skill_writes;

/// Cursor refuses to mirror a plugin directory with no manifest, so every
/// asset-placement test ships the manifest its plugin would really carry.
fn plugin_manifest(plugin: &str) -> crate::common::PluginAsset {
    crate::common::PluginAsset::new(
        plugin.to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        format!("{{\"name\": \"{plugin}\"}}").into_bytes(),
        false,
    )
}

/// Marks a `plugins/local` directory as one skrills mirrored, which is what
/// makes it eligible for pruning.
fn mark_as_mirrored(plugin_dir: &std::path::Path) {
    std::fs::create_dir_all(plugin_dir).unwrap();
    std::fs::write(plugin_dir.join(super::MIRROR_MARKER), b"marker").unwrap();
}

/// The items as Cursor sees them on disk, without the trailing frontmatter
/// stash the reader turns back into frontmatter.
fn as_written(mut items: Vec<Command>) -> Vec<Command> {
    for item in &mut items {
        let text = std::fs::read_to_string(&item.source_path).unwrap();
        let body = match super::utils::take_stash(&text) {
            Some((body, _)) => format!("{body}\n"),
            None => text,
        };
        item.content = body.into_bytes();
    }
    items
}

fn make_skill_with_frontmatter(name: &str) -> Command {
    let content = format!(
        "---\nname: {}\ndescription: A test skill\ncategory: testing\ntags:\n  - test\n---\n\n# {} Skill\n\nDo the thing.\n",
        name, name
    );
    make_command(name, &content)
}

/// The frontmatter fields of a written Cursor skill, parsed as YAML, plus the
/// body that follows them.
fn cursor_skill_frontmatter(content: &str) -> (serde_norway::Mapping, String) {
    let (yaml, body, _) = skrills_validate::frontmatter::split_frontmatter(content);
    let yaml = yaml.unwrap_or_else(|| panic!("Cursor skill has no frontmatter:\n{content}"));
    let fields: serde_norway::Mapping = serde_norway::from_str(&yaml)
        .unwrap_or_else(|e| panic!("frontmatter is not valid YAML ({e}):\n{content}"));
    (fields, body.to_string())
}

fn plugin_skill(plugin: &str, skill: &str) -> crate::common::PluginAsset {
    crate::common::PluginAsset::new(
        plugin.to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(format!("skills/{skill}/SKILL.md")),
        format!("---\nname: {skill}\ndescription: d\n---\n# {skill}\n").into_bytes(),
        false,
    )
}

/// A plugin's `hooks/hooks.json` asset with the given body.
fn plugin_hooks_asset(plugin: &str, body: &str) -> crate::common::PluginAsset {
    crate::common::PluginAsset::new(
        plugin.to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("hooks/hooks.json"),
        body.as_bytes().to_vec(),
        false,
    )
}

fn shipped(plugin: &str, path: &str) -> crate::common::PluginAsset {
    crate::common::PluginAsset::new(
        plugin.to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(path),
        format!("# {path}\n").into_bytes(),
        false,
    )
}

/// A Cursor root at `tmp/cursor` whose Claude home `tmp/claude` records and
/// enables each id in `imported`, as Cursor's own import reads it.
fn importing_adapter(tmp: &TempDir, imported: &[&str]) -> CursorAdapter {
    let claude = tmp.path().join("claude");
    let mut plugins = serde_json::Map::new();
    let mut enabled = serde_json::Map::new();
    for id in imported {
        let install = claude.join("plugins/cache").join(id);
        std::fs::create_dir_all(&install).unwrap();
        plugins.insert(
            (*id).to_string(),
            serde_json::json!([{ "scope": "user", "installPath": install }]),
        );
        enabled.insert((*id).to_string(), serde_json::Value::Bool(true));
    }
    std::fs::create_dir_all(claude.join("plugins")).unwrap();
    std::fs::write(
        claude.join("plugins/installed_plugins.json"),
        serde_json::json!({ "version": 2, "plugins": plugins }).to_string(),
    )
    .unwrap();
    std::fs::write(
        claude.join("settings.json"),
        serde_json::json!({ "enabledPlugins": enabled }).to_string(),
    )
    .unwrap();
    CursorAdapter::with_root(tmp.path().join("cursor")).with_claude_dir(claude)
}
