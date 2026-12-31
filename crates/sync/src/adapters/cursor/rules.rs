//! Rules reading and writing for Cursor adapter.
//!
//! Cursor rules are `.mdc` (or `.md`) files in `.cursor/rules/` with optional
//! YAML frontmatter controlling application mode:
//!
//! | Mode           | Frontmatter                                           |
//! |----------------|-------------------------------------------------------|
//! | Always         | `alwaysApply: true`                                   |
//! | Auto-attach    | `globs: "pattern"`, `alwaysApply: false`              |
//! | Agent-requested| `description: "..."` only (no globs, not alwaysApply) |
//! | Manual         | No frontmatter fields                                 |
//!
//! ## Claude → Cursor Mapping
//!
//! - `CLAUDE.md` (read as the instruction `CLAUDE`) → `.cursor/rules/claude.mdc`
//!   with `alwaysApply: true`
//! - `.claude/rules/*.md` with globs → `.cursor/rules/*.mdc` preserving globs
//! - Other instructions → agent-requested rules with description

use super::paths::rules_dir;
use super::utils::{parse_frontmatter, render_frontmatter};
use crate::adapters::utils::{item_files, read_command, sanitize_name_kebab};
use crate::common::Command;
use crate::report::WriteReport;
use crate::Result;
use std::path::Path;

/// Reads all rules from `.cursor/rules/` (both `.mdc` and `.md` files).
pub fn read_rules(root: &Path) -> Result<Vec<Command>> {
    let dir = rules_dir(root);
    let mut rules = Vec::new();
    for path in item_files(&dir, 5) {
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        if ext != "mdc" && ext != "md" {
            continue;
        }

        let name = path
            .strip_prefix(&dir)
            .ok()
            .and_then(|rel| {
                rel.with_extension("")
                    .to_str()
                    .map(|s| s.replace(std::path::MAIN_SEPARATOR, "-"))
            })
            .unwrap_or_else(|| {
                path.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("unknown")
                    .to_string()
            });

        rules.extend(read_command(name, &path));
    }

    rules.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(rules)
}

/// Writes rules as `.cursor/rules/{name}.mdc` files.
///
/// Generates appropriate `.mdc` frontmatter based on the source content:
/// - Content from CLAUDE.md → `alwaysApply: true`
/// - Content with existing glob metadata → preserves globs
/// - Other content → agent-requested mode (description only)
pub fn write_rules(root: &Path, instructions: &[Command]) -> Result<WriteReport> {
    let dir = rules_dir(root);
    let mut report = WriteReport::default();

    if instructions.is_empty() {
        return Ok(report);
    }

    crate::adapters::utils::create_dir_all(&dir)?;

    let mut writer = crate::adapters::utils::BatchWriter::new(&dir);
    for instruction in instructions {
        let content_str = String::from_utf8_lossy(&instruction.content);
        let name = sanitize_name_kebab(&instruction.name);

        // Determine rule mode based on source
        let (frontmatter, body) = derive_rule_mode(&instruction.name, &content_str);
        let mdc_content = render_frontmatter(&frontmatter, &body);

        writer.write_single(
            &instruction.name,
            &name,
            ".mdc",
            mdc_content.as_bytes(),
            &mut report,
        )?;
    }

    Ok(report)
}

/// Derives the appropriate Cursor rule mode from the source instruction.
///
/// Returns (frontmatter_fields, body_content).
fn derive_rule_mode(
    name: &str,
    content: &str,
) -> (std::collections::HashMap<String, String>, String) {
    let mut fields = std::collections::HashMap::new();

    // Check if the content already has frontmatter (e.g., from .claude/rules/)
    let (existing_fields, body) = parse_frontmatter(content);

    // If source already has globs, preserve them
    if let Some(globs) = existing_fields.get("globs") {
        fields.insert("globs".to_string(), globs.clone());
        fields.insert("alwaysApply".to_string(), "false".to_string());
        if let Some(desc) = existing_fields.get("description") {
            fields.insert("description".to_string(), desc.clone());
        }
        return (fields, body.to_string());
    }

    // If source has alwaysApply, honor it
    if existing_fields
        .get("alwaysApply")
        .is_some_and(|v| v == "true")
    {
        fields.insert("alwaysApply".to_string(), "true".to_string());
        if let Some(desc) = existing_fields.get("description") {
            fields.insert("description".to_string(), desc.clone());
        }
        return (fields, body.to_string());
    }

    // CLAUDE.md, CLAUDE, claude-md (read-back form), or claude-instructions → always apply
    let name_lower = name.to_lowercase();
    if name_lower == "claude"
        || name_lower == "claude.md"
        || name_lower == "claude-md"
        || name_lower.contains("claude-instruction")
    {
        fields.insert("alwaysApply".to_string(), "true".to_string());
        fields.insert(
            "description".to_string(),
            "Project instructions (migrated from CLAUDE.md)".to_string(),
        );
        return (fields, body.to_string());
    }

    // Default: agent-requested mode (description, no globs, and alwaysApply
    // false). The agent picks the rule by its description, so the source's own
    // one wins over the synthetic fallback.
    fields.insert("alwaysApply".to_string(), "false".to_string());
    let description = existing_fields
        .get("description")
        .cloned()
        .unwrap_or_else(|| format!("Rule: {}", name.replace('-', " ")));
    fields.insert("description".to_string(), description);

    (fields, body.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derive_claude_md_as_always_apply() {
        let (fields, _body) =
            derive_rule_mode("CLAUDE.md", "# Project Instructions\n\nDo things.\n");
        assert_eq!(fields.get("alwaysApply").unwrap(), "true");
        assert!(fields.get("description").unwrap().contains("CLAUDE.md"));
    }

    #[test]
    fn derive_glob_scoped_rule() {
        let content =
            "---\nglobs: \"**/*.test.ts\"\ndescription: Testing rules\n---\n\n# Test Guidelines\n";
        let (fields, body) = derive_rule_mode("testing", content);
        assert_eq!(fields.get("globs").unwrap(), "\"**/*.test.ts\"");
        assert_eq!(fields.get("alwaysApply").unwrap(), "false");
        assert!(body.starts_with("# Test Guidelines"));
    }

    #[test]
    fn derive_claude_md_readback_form_as_always_apply() {
        // An instruction named `CLAUDE.md` (not the reader's `CLAUDE`) is
        // written to claude-md.mdc and reads back as "claude-md"
        let (fields, _body) =
            derive_rule_mode("claude-md", "# Project Instructions\n\nDo things.\n");
        assert_eq!(
            fields.get("alwaysApply").unwrap(),
            "true",
            "claude-md (read-back form) should be alwaysApply"
        );
    }

    /// An agent-requested rule is selected by its description, so replacing
    /// the source's own one changes when the rule applies.
    #[test]
    fn derive_agent_requested_rule_keeps_the_source_description() {
        let content = "---\ndescription: Use when writing React\n---\n\n# React\n";
        let (fields, _body) = derive_rule_mode("react-rule", content);
        assert_eq!(fields.get("alwaysApply").unwrap(), "false");
        assert_eq!(
            fields.get("description").map(String::as_str),
            Some("Use when writing React")
        );
    }

    #[test]
    fn derive_default_agent_requested() {
        let (fields, _body) = derive_rule_mode("code-style", "# Code Style\n\nUse tabs.\n");
        assert_eq!(fields.get("alwaysApply").unwrap(), "false");
        assert!(fields.contains_key("description"));
        assert!(!fields.contains_key("globs"));
    }
}
