//! Skills reading for Copilot adapter.

use super::paths::skills_dir;
use crate::adapters::utils::{collect_module_files, item_files, read_command};
use crate::common::Command;
use crate::Result;
use std::path::Path;

/// Reads skills from the skills directory.
pub fn read_skills(root: &Path) -> Result<Vec<Command>> {
    let skills_dir = skills_dir(root);
    let mut skills = Vec::new();
    for path in item_files(&skills_dir, 20) {
        // Copilot skills are discovered via ~/.copilot/skills/**/SKILL.md
        if path.file_name().is_none_or(|n| n != "SKILL.md") {
            continue;
        }

        // Use the parent directory path relative to skills_dir as the skill identifier.
        // Example: ~/.copilot/skills/pdf-processing/SKILL.md -> "pdf-processing"
        // Example: ~/.copilot/skills/nested/foo/SKILL.md -> "nested/foo"
        let skill_dir = path.parent().unwrap_or(&path);
        let name = skill_dir
            .strip_prefix(&skills_dir)
            .ok()
            .map(skrills_discovery::slash_name)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".to_string());

        let Some(skill) = read_command(name, &path) else {
            continue;
        };
        skills.push(Command {
            modules: collect_module_files(skill_dir),
            ..skill
        });
    }
    Ok(skills)
}
