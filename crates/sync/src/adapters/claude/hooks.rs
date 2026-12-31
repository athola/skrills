//! Hook discovery and writing for the Claude adapter.
//!
//! Walks `~/.claude/hooks/` and the plugins cache, keeping the most
//! recently modified version per hook name.

use crate::common::Command;
use crate::report::WriteReport;
use crate::Result;

use super::plugin_cache::newest_markdown_items;
use super::ClaudeAdapter;

pub(super) fn read_hooks_impl(adapter: &ClaudeAdapter) -> Result<Vec<Command>> {
    Ok(newest_markdown_items(
        &adapter.hooks_dir(),
        &adapter.config_root_ref().join("plugins/cache"),
        "hooks",
    ))
}

/// Claude Code loads hooks only from the `hooks` key of its settings files,
/// plugin `hooks/hooks.json` and skill/agent frontmatter
/// (code.claude.com/docs/en/hooks). A file in `~/.claude/hooks/` is never
/// run, so no hook is written there; each one is reported for the user to add
/// to settings.json.
pub(super) fn write_hooks_impl(_adapter: &ClaudeAdapter, hooks: &[Command]) -> Result<WriteReport> {
    let mut report = WriteReport::default();
    for hook in hooks {
        report
            .skipped
            .push(crate::report::SkipReason::AgentSpecificFeature {
                item: hook.name.clone(),
                feature: "hooks outside settings.json, which Claude Code does not load".to_string(),
                suggestion:
                    "Add the hook to the `hooks` section of ~/.claude/settings.json by hand"
                        .to_string(),
            });
    }
    Ok(report)
}
