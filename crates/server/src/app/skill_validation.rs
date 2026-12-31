//! Validating one skill and repairing it, for `skrills validate` and the
//! `validate-skills` tool alike.

use skrills_discovery::SkillMeta;
use skrills_validate::{
    autofix_frontmatter, validate_skill, AutofixOptions, ValidationResult, ValidationTarget,
};

/// What to do with a skill that fails the target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Autofix {
    /// Validate only.
    Off,
    /// Rewrite the file in place, with a backup when `backup` is set.
    Write { backup: bool },
    /// Compute the fix and validate the fixed text, writing nothing.
    Preview,
}

/// How a skill's repair went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Repair {
    /// None was asked for, needed or possible.
    None,
    /// The skill was changed (or would be, under [`Autofix::Preview`]).
    Fixed,
    /// The skill was left alone because a plugin or mirror owns it.
    Managed,
    Failed(String),
}

/// A skill's text and validation result, both after any repair.
#[derive(Debug)]
pub struct CheckedSkill {
    pub content: String,
    pub result: ValidationResult,
    pub repair: Repair,
}

/// Validates `meta` against `target`, repairing it first if it fails and
/// `autofix` says to. The error is the skill file's: it could not be read.
pub fn check_skill(
    meta: &SkillMeta,
    target: ValidationTarget,
    autofix: Autofix,
) -> std::io::Result<CheckedSkill> {
    let content = std::fs::read_to_string(&meta.path)?;
    let result = validate_skill(&meta.path, &content, target);
    let mut checked = CheckedSkill {
        content,
        result,
        repair: Repair::None,
    };
    // Claude accepts what the autofix adds as optional. `has_errors` covers
    // whichever target was checked: `codex_valid` stays true under `copilot`.
    if autofix == Autofix::Off || target == ValidationTarget::Claude || !checked.result.has_errors()
    {
        return Ok(checked);
    }
    if skrills_discovery::cleanup::is_managed_skill(meta) {
        checked.repair = Repair::Managed;
        return Ok(checked);
    }
    let options = AutofixOptions {
        create_backup: matches!(autofix, Autofix::Write { backup: true }),
        write_changes: matches!(autofix, Autofix::Write { .. }),
        // The directory name, not the discovery key `bad/SKILL.md`.
        suggested_name: meta
            .path
            .parent()
            .and_then(|dir| dir.file_name())
            .map(|name| name.to_string_lossy().into_owned()),
        suggested_description: None,
    };
    match autofix_frontmatter(&meta.path, &checked.content, &options) {
        Ok(fix) if fix.modified => {
            checked.result = validate_skill(&meta.path, &fix.content, target);
            checked.content = fix.content;
            checked.repair = Repair::Fixed;
        }
        Ok(_) => {}
        Err(e) => checked.repair = Repair::Failed(e),
    }
    Ok(checked)
}
