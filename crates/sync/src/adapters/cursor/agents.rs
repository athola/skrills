//! Agent reading and writing for Cursor adapter.
//!
//! Cursor agents are markdown files with YAML frontmatter in `.cursor/agents/`.
//! Key differences from Claude agents:
//! - `background: true` → `is_background: true`
//! - `tools` and `isolation` fields are Claude-only: stripped from the Cursor
//!   frontmatter and kept in a trailing `<!-- skrills:frontmatter ... -->`
//!   comment that reading the agent back from Cursor puts into the frontmatter
//!   again. A `tools` list with no write tool becomes `readonly: true`, which
//!   comes off again on that read; one with a write tool is reported, since
//!   Cursor has no way to keep it
//! - `is_background` is not renamed back to `background` on read
//! - `readonly` is Cursor-only (preserved on read)
//! - `model` is copied unchanged (not translated)

use super::paths::agents_dir;
use super::utils::{stash_frontmatter, take_stash};
use crate::adapters::utils::hash_content;
use crate::adapters::utils::sanitize_name_kebab;
use crate::common::{Command, ContentFormat};
use crate::report::{SkipReason, WriteReport};
use crate::Result;
use std::fs;
use std::path::Path;

/// Reads all agents from `.cursor/agents/*.md`.
pub fn read_agents(root: &Path) -> Result<Vec<Command>> {
    let dir = agents_dir(root);
    if !dir.exists() {
        return Ok(vec![]);
    }

    let mut agents = Vec::new();

    for entry in fs::read_dir(&dir)? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                tracing::warn!(error = %e, "Skipping unreadable directory entry");
                continue;
            }
        };
        let path = entry.path();

        // `file_type` does not follow links: a linked file could be any file
        // on disk, and it would be copied into every other tool.
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        if path
            .file_name()
            .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        {
            continue;
        }

        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext != "md" {
            continue;
        }

        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_string();

        let Some((content, modified)) = crate::adapters::utils::read_item_file(&path) else {
            continue;
        };
        // A copy this crate wrote gets its Claude-only lines back.
        let content = match std::str::from_utf8(&content).ok().and_then(restore_agent) {
            Some(restored) => restored.into_bytes(),
            None => content,
        };
        let hash = hash_content(&content);

        agents.push(Command {
            name,
            content,
            source_path: path,
            modified,
            hash,
            modules: vec![],
            content_format: ContentFormat::default(),
            plugin_origin: None,
        });
    }

    agents.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(agents)
}

/// Writes agents to `.cursor/agents/{name}.md`.
///
/// Translates Claude agent frontmatter to Cursor conventions:
/// - `background: true` → `is_background: true`
/// - `tools` and `isolation` fields are stripped; a `tools` list with no
///   write tool becomes `readonly: true`
pub fn write_agents(root: &Path, agents: &[Command]) -> Result<WriteReport> {
    let dir = agents_dir(root);
    let mut report = WriteReport::default();

    if agents.is_empty() {
        return Ok(report);
    }

    crate::adapters::utils::create_dir_all(&dir)?;

    let mut writer = crate::adapters::utils::BatchWriter::new(&dir);
    for agent in agents {
        let name = sanitize_name_kebab(&agent.name);
        let Some(translated) = render_agent(agent, &mut report) else {
            continue;
        };
        writer.write_single(&agent.name, &name, ".md", &translated, &mut report)?;
    }

    Ok(report)
}

/// The bytes [`write_agents`] writes for `agent`, or `None` (with the reason
/// in `report`) when it writes nothing.
pub(super) fn render_agent(agent: &Command, report: &mut WriteReport) -> Option<Vec<u8>> {
    // Translate frontmatter fields
    let content_str = match std::str::from_utf8(&agent.content) {
        Ok(s) => s,
        Err(e) => {
            report.skipped.push(SkipReason::ParseError {
                item: agent.name.clone(),
                error: format!("not valid UTF-8: {e}"),
            });
            return None;
        }
    };
    let (translated, dropped) = translate_agent_frontmatter(content_str);
    let tools = claude_tools(&dropped);
    // `readonly` is the only restriction a Cursor agent has, so an agent
    // Claude kept from writing gets it in place of its tool list.
    let can_write = tools
        .as_ref()
        .map(|names| names.iter().any(|n| WRITE_TOOLS.contains(&tool_base(n))));
    let translated = match can_write {
        Some(false) if !has_frontmatter_key(&translated, "readonly") => with_readonly(&translated),
        _ => translated,
    };
    let translated = if dropped.is_empty() {
        translated
    } else {
        stash_frontmatter(&translated, &dropped).unwrap_or(translated)
    };
    if dropped.lines().any(|l| l.starts_with("isolation:")) {
        report.warnings.push(format!(
            "Agent {} sets `isolation` in Claude; Cursor agents have no such field, so \
             the Cursor copy runs without it.",
            agent.name
        ));
    }
    if can_write == Some(true) {
        report.warnings.push(format!(
            "Agent {} limits its tools in Claude; Cursor agents have no tool list, so it \
             can use every tool there.",
            agent.name
        ));
    }
    Some(translated.into_bytes())
}

/// Claude tools that change files or run commands; an agent allowed none of
/// them is read-only.
const WRITE_TOOLS: &[&str] = &["Write", "Edit", "MultiEdit", "NotebookEdit", "Bash"];

/// The tool names in the `tools` lines [`translate_agent_frontmatter`]
/// dropped, in any of Claude's forms (`a, b`, `[a, b]`, a `- a` block list).
/// `None` when the agent had no `tools` key.
fn claude_tools(dropped: &str) -> Option<Vec<String>> {
    let mut lines = dropped.lines().skip_while(|l| !l.starts_with("tools:"));
    let first = lines.next()?.strip_prefix("tools:")?;
    let block = lines.take_while(|l| is_block_continuation(l));
    let text = std::iter::once(first)
        .chain(block)
        .collect::<Vec<_>>()
        .join(",");
    Some(
        text.split(',')
            .map(|t| {
                t.trim()
                    .trim_start_matches(['[', '-'])
                    .trim_end_matches(']')
            })
            .map(|t| t.trim().trim_matches(['"', '\'']).to_string())
            .filter(|t| !t.is_empty())
            .collect(),
    )
}

/// An indented line, or a `- item` that YAML lets a block list put at its
/// key's own indent: either belongs to the key above it.
fn is_block_continuation(line: &str) -> bool {
    line.starts_with([' ', '\t']) || line == "-" || line.starts_with("- ")
}

/// `Bash(git:*)` grants `Bash`.
fn tool_base(tool: &str) -> &str {
    tool.split('(').next().unwrap_or(tool).trim()
}

fn has_frontmatter_key(content: &str, key: &str) -> bool {
    let (raw, _, _) = skrills_validate::frontmatter::split_frontmatter(content);
    raw.is_some_and(|fm| fm.lines().any(|l| l.starts_with(&format!("{key}:"))))
}

/// Adds `readonly: true` as the last frontmatter line of a translated agent.
fn with_readonly(translated: &str) -> String {
    match translated.get(3..).and_then(|rest| rest.find("\n---\n")) {
        Some(at) => {
            let at = at + 3;
            format!("{}\nreadonly: true{}", &translated[..at], &translated[at..])
        }
        None => translated.to_string(),
    }
}

/// Puts the Claude-only lines a Cursor copy stashed back at the end of its
/// frontmatter. `None` when the file carries no stash.
fn restore_agent(content: &str) -> Option<String> {
    let (body, dropped) = take_stash(content)?;
    let (raw, rest, _) = skrills_validate::frontmatter::split_frontmatter(body);
    let mut fm = raw?;
    // The writer's `readonly: true` stood in for the `tools` restored here.
    if claude_tools(dropped).is_some() {
        fm = fm
            .lines()
            .filter(|l| *l != "readonly: true")
            .collect::<Vec<_>>()
            .join("\n");
    }
    let mut out = format!("---\n{fm}\n{dropped}\n---\n");
    if !rest.is_empty() {
        out.push('\n');
        out.push_str(&rest);
        out.push('\n');
    }
    Some(out)
}

/// Translates Claude agent frontmatter to Cursor conventions.
///
/// - Renames `background` → `is_background`
/// - Strips `tools` and `isolation` fields (not supported by Cursor)
/// - Passes through all other fields unchanged
///
/// Returns the translated file and the stripped lines (empty when none).
fn translate_agent_frontmatter(content: &str) -> (String, String) {
    let (raw_frontmatter, body, _line) = skrills_validate::frontmatter::split_frontmatter(content);

    let Some(frontmatter_str) = raw_frontmatter else {
        return (content.to_string(), String::new());
    };

    let mut translated_lines = Vec::new();
    let mut dropped_lines: Vec<&str> = Vec::new();
    let mut skipping_block = false;

    for line in frontmatter_str.lines() {
        let trimmed_line = line.trim();

        // Skip Claude-only fields and their multi-line continuations
        if trimmed_line.starts_with("tools:") || trimmed_line.starts_with("isolation:") {
            skipping_block = true;
            dropped_lines.push(line);
            continue;
        }

        // If we were skipping a block field, continue skipping continuation lines
        // (indented lines or list items that belong to the previous field)
        if skipping_block {
            if is_block_continuation(line) {
                dropped_lines.push(line);
                continue;
            }
            // Non-continuation line: stop skipping
            skipping_block = false;
        }

        // Rename background → is_background
        if trimmed_line.starts_with("background:") {
            let value = trimmed_line
                .strip_prefix("background:")
                .unwrap_or("false")
                .trim();
            translated_lines.push(format!("is_background: {}", value));
        } else {
            translated_lines.push(line.to_string());
        }
    }

    let mut result = String::from("---\n");
    result.push_str(&translated_lines.join("\n"));
    result.push_str("\n---\n");
    if !body.is_empty() {
        result.push('\n');
        result.push_str(&body);
    }
    (result, dropped_lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translate_background_to_is_background() {
        let input = "---\nname: reviewer\nbackground: true\nmodel: claude-sonnet-4-6\n---\n\nReview code.\n";
        let output = translate_agent_frontmatter(input).0;
        assert!(output.contains("is_background: true"));
        // Verify the standalone "background:" key is gone (not just a substring match)
        for line in output.lines() {
            let trimmed = line.trim();
            assert!(
                !trimmed.starts_with("background:"),
                "Found standalone 'background:' line: {}",
                trimmed
            );
        }
        assert!(output.contains("name: reviewer"));
    }

    /// YAML allows a block list at the key's own indent. Those `- Read` lines
    /// used to stay behind as orphans in the Cursor frontmatter, and the tool
    /// list came out empty, so an agent with Bash was marked read-only.
    #[test]
    fn translate_strips_an_unindented_block_list_and_reads_its_tools() {
        let input = "---\nname: builder\ntools:\n- Read\n- Bash\nmodel: opus\n---\n\nBuild.\n";
        let (output, dropped) = translate_agent_frontmatter(input);
        assert!(!output.contains("- Read"), "{output}");
        assert!(!output.contains("- Bash"), "{output}");
        assert!(output.contains("model: opus"), "{output}");
        assert_eq!(
            claude_tools(&dropped),
            Some(vec!["Read".to_string(), "Bash".to_string()])
        );
    }

    #[test]
    fn translate_strips_tools_and_isolation() {
        let input = "---\nname: builder\ntools: [Read, Write, Bash]\nisolation: worktree\nmodel: opus\n---\n\nBuild things.\n";
        let output = translate_agent_frontmatter(input).0;
        assert!(!output.contains("tools:"));
        assert!(!output.contains("isolation:"));
        assert!(output.contains("name: builder"));
        assert!(output.contains("model: opus"));
    }

    #[test]
    fn translate_strips_multiline_tools_list() {
        let input = "---\nname: builder\ntools:\n  - Read\n  - Write\n  - Bash\nmodel: opus\n---\n\nBuild things.\n";
        let output = translate_agent_frontmatter(input).0;
        assert!(!output.contains("tools:"), "tools: should be stripped");
        assert!(
            !output.contains("  - Read"),
            "tool list items should be stripped"
        );
        assert!(
            !output.contains("  - Write"),
            "tool list items should be stripped"
        );
        assert!(
            !output.contains("  - Bash"),
            "tool list items should be stripped"
        );
        assert!(output.contains("name: builder"));
        assert!(output.contains("model: opus"));
    }

    #[test]
    fn translate_no_frontmatter_passthrough() {
        let input = "# Just markdown\n\nNo frontmatter here.\n";
        let output = translate_agent_frontmatter(input).0;
        assert_eq!(output, input);
    }

    /// T3: translate_agent_frontmatter produces the expected output format:
    /// ---\nfield: value\n---\n\nbody
    #[test]
    fn translate_agent_frontmatter_output_format() {
        let input =
            "---\nname: test-agent\ndescription: A test agent\nmodel: opus\n---\n\nDo the work.\n";
        let output = translate_agent_frontmatter(input).0;

        // Must start with opening delimiter
        assert!(
            output.starts_with("---\n"),
            "Output must start with '---\\n', got: {:?}",
            &output[..20.min(output.len())]
        );

        // Must have closing delimiter
        let after_open = &output[4..]; // skip "---\n"
        let close_pos = after_open.find("\n---\n");
        assert!(
            close_pos.is_some(),
            "Output must contain closing '\\n---\\n' delimiter"
        );

        // Extract frontmatter between delimiters
        let fm = &after_open[..close_pos.unwrap()];
        assert!(
            fm.contains("name: test-agent"),
            "Frontmatter must preserve name"
        );
        assert!(
            fm.contains("description: A test agent"),
            "Frontmatter must preserve description"
        );
        assert!(
            fm.contains("model: opus"),
            "Frontmatter must preserve model"
        );

        // Body must follow after the closing delimiter
        let body_start = close_pos.unwrap() + 5; // skip "\n---\n"
        let body = &after_open[body_start..];
        assert!(
            body.contains("Do the work."),
            "Body must be preserved after frontmatter, got: {:?}",
            body
        );
    }
}
