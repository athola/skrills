//! Auto-fix functionality for skills.
//!
//! Provides utilities to automatically fix frontmatter and body content
//! to make skills compatible with Codex CLI, Copilot CLI, and Cursor.

use crate::codex::{MAX_DESCRIPTION_LENGTH, MAX_NAME_LENGTH};
use crate::frontmatter::{generate_frontmatter, has_frontmatter, parse_frontmatter, yaml_scalar};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

/// Minimum word count for a skill body to be considered complete.
const MIN_BODY_WORDS: usize = 30;

/// Result of an autofix operation.
#[derive(Debug, Clone)]
pub struct AutofixResult {
    /// Whether changes were made.
    pub modified: bool,
    /// The new content (if modified).
    pub content: String,
    /// Description of what was changed.
    pub changes: Vec<String>,
    /// Path to backup file (if created).
    pub backup_path: Option<std::path::PathBuf>,
}

/// Options for autofix behavior.
#[derive(Debug, Clone, Default)]
pub struct AutofixOptions {
    /// Create a backup before modifying.
    pub create_backup: bool,
    /// Actually write the changes to disk.
    pub write_changes: bool,
    /// Override name (if not present in content).
    pub suggested_name: Option<String>,
    /// Override description (if not present in content).
    pub suggested_description: Option<String>,
}

/// Generate a name from a file path.
pub fn derive_name_from_path(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| {
            // Convert SKILL to just the skill name, handle nested paths
            if s.eq_ignore_ascii_case("SKILL") {
                // Try to get parent directory name
                path.parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .unwrap_or("skill")
                    .to_string()
            } else {
                s.to_string()
            }
        })
        .unwrap_or_else(|| "skill".to_string())
}

/// Extract a description from markdown content.
///
/// Looks for the first paragraph or heading to use as a description.
pub fn derive_description_from_content(content: &str) -> String {
    let mut in_fence = false;

    for line in content.lines() {
        let trimmed = line.trim();

        // Skip fenced code blocks, fence lines included.
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }

        // Skip empty lines and headings
        if trimmed.is_empty() {
            continue;
        }

        // If it's a heading, extract the text
        if trimmed.starts_with('#') {
            let text = trimmed.trim_start_matches('#').trim();
            if !text.is_empty() {
                return truncate_description(text);
            }
            continue;
        }

        // Skip indented code blocks
        if line.starts_with("    ") || line.starts_with('\t') {
            continue;
        }

        // Use first non-empty, non-heading line as description
        return truncate_description(trimmed);
    }

    "A skill file".to_string()
}

/// Codex and the Agent Skills spec count the limit in characters, so the cut
/// is made on a character boundary rather than a byte offset.
fn truncate_description(desc: &str) -> String {
    if desc.chars().count() <= MAX_DESCRIPTION_LENGTH {
        desc.to_string()
    } else {
        let mut truncated: String = desc.chars().take(MAX_DESCRIPTION_LENGTH - 3).collect();
        truncated.push_str("...");
        truncated
    }
}

/// Normalize a name to kebab-case.
pub fn to_kebab_case(name: &str) -> String {
    name.chars()
        .flat_map(|c| {
            let mapped: Vec<char> = if c.is_alphanumeric() {
                c.to_lowercase().collect()
            } else {
                vec!['-']
            };
            mapped
        })
        .collect::<String>()
        .split('-')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// Kebab-cases `name`, or returns `"skill"` when nothing usable is left.
fn kebab_or_default(name: &str) -> String {
    match to_kebab_case(name) {
        k if k.is_empty() => "skill".to_string(),
        k => k,
    }
}

/// Scaffold body sections when content is too short.
///
/// Adds Overview, Instructions, When to Use, and Output Format sections
/// based on the skill's description.
pub fn scaffold_body(body: &str, description: &str) -> (String, Vec<String>) {
    let words: usize = body.split_whitespace().count();
    if words >= MIN_BODY_WORDS {
        return (body.to_string(), vec![]);
    }

    let mut changes = Vec::new();
    let mut result = body.trim().to_string();

    let has_heading = body.lines().any(|l| l.starts_with('#'));
    let has_instructions = body.to_lowercase().contains("instructions")
        || body.to_lowercase().contains("steps")
        || body.to_lowercase().contains("workflow");
    let has_when = body.to_lowercase().contains("when to use")
        || body.to_lowercase().contains("triggers")
        || body.to_lowercase().contains("use when");
    let has_output = body.to_lowercase().contains("output")
        || body.to_lowercase().contains("format")
        || body.to_lowercase().contains("response");

    if !has_heading {
        result.push_str("\n\n## Overview\n\n");
        result.push_str(description);
        result.push('\n');
        changes.push("Added Overview section from description".to_string());
    }

    if !has_instructions {
        result.push_str("\n## Instructions\n\n");
        result.push_str("1. Analyze the context and requirements\n");
        result.push_str("2. Apply the skill logic\n");
        result.push_str("3. Validate the output\n");
        changes.push("Added Instructions section template".to_string());
    }

    let desc_lower = description.to_lowercase();
    if !has_when {
        result.push_str("\n## When to Use\n\n");
        result.push_str(&format!("Use this skill when you need to {desc_lower}.\n"));
        changes.push("Added When to Use section".to_string());
    }

    if !has_output {
        result.push_str("\n## Output Format\n\n");
        result.push_str("Provide clear, structured output appropriate to the task.\n");
        changes.push("Added Output Format section template".to_string());
    }

    (result, changes)
}

/// Add or update frontmatter to make a skill Codex-compatible.
pub fn autofix_frontmatter(
    path: &Path,
    content: &str,
    options: &AutofixOptions,
) -> Result<AutofixResult, String> {
    let mut changes = Vec::new();
    let mut modified = false;

    let new_content = if has_frontmatter(content) {
        // Parse existing frontmatter and potentially update it
        let parsed = parse_frontmatter(content)?;

        if let Some(fm) = parsed.frontmatter {
            // Track if fields were originally missing
            let name_was_missing = fm.name.is_none();
            let desc_was_missing = fm.description.is_none();

            let name = fm
                .name
                .or(options.suggested_name.clone())
                .unwrap_or_else(|| derive_name_from_path(path));

            let description = fm
                .description
                .or(options.suggested_description.clone())
                .unwrap_or_else(|| derive_description_from_content(&parsed.content));

            // Normalize name to kebab-case; a name with no letters or digits
            // would become empty (YAML null), so fall back to the path.
            let kebab = match to_kebab_case(&name) {
                k if k.is_empty() => kebab_or_default(&derive_name_from_path(path)),
                k => k,
            };
            let name_normalized = kebab != name;
            let name = if name_normalized {
                changes.push(format!("Normalized name to kebab-case: {kebab}"));
                modified = true;
                kebab
            } else {
                name
            };

            // Truncate if needed
            let name = if name.chars().count() > MAX_NAME_LENGTH {
                changes.push(format!(
                    "Truncated name from {} to {} chars",
                    name.chars().count(),
                    MAX_NAME_LENGTH
                ));
                modified = true;
                name.chars().take(MAX_NAME_LENGTH).collect::<String>()
            } else {
                name
            };

            let description = if description.chars().count() > MAX_DESCRIPTION_LENGTH {
                changes.push(format!(
                    "Truncated description from {} to {} chars",
                    description.chars().count(),
                    MAX_DESCRIPTION_LENGTH
                ));
                modified = true;
                truncate_description(&description)
            } else {
                description
            };

            // Check if we need to add missing fields
            if name_was_missing {
                changes.push(format!("Added name: {name}"));
                modified = true;
            }
            if desc_was_missing {
                changes.push("Added description".to_string());
                modified = true;
            }

            // Scaffold body if too short
            let (body, body_changes) = scaffold_body(&parsed.content, &description);
            if !body_changes.is_empty() {
                changes.extend(body_changes);
                modified = true;
            }

            if modified {
                let other_keys = parsed
                    .raw_frontmatter
                    .as_deref()
                    .map(without_identity_keys)
                    .unwrap_or_default();
                format!(
                    "---\nname: {}\ndescription: {}\n{other_keys}---\n{body}",
                    yaml_scalar(&name),
                    yaml_scalar(&description)
                )
            } else {
                content.to_string()
            }
        } else {
            return Err(
                "Frontmatter opens with `---` but has no closing `---` line; fix it by hand"
                    .to_string(),
            );
        }
    } else {
        // No frontmatter - add it
        let name = match to_kebab_case(
            &options
                .suggested_name
                .clone()
                .unwrap_or_else(|| derive_name_from_path(path)),
        ) {
            k if k.is_empty() => kebab_or_default(&derive_name_from_path(path)),
            k => k,
        };

        let description = options
            .suggested_description
            .clone()
            .unwrap_or_else(|| derive_description_from_content(content));

        changes.push(format!("Added frontmatter with name: {name}"));
        modified = true;

        // Scaffold body if too short
        let (body, body_changes) = scaffold_body(content, &description);
        changes.extend(body_changes);

        format!("{}\n{}", generate_frontmatter(&name, &description), body)
    };

    let mut result = AutofixResult {
        modified,
        content: new_content.clone(),
        changes,
        backup_path: None,
    };

    // Write changes if requested
    if modified && options.write_changes {
        // Create backup if requested
        if options.create_backup {
            let mut backup_name = path.as_os_str().to_owned();
            backup_name.push(".bak");
            let backup_path = std::path::PathBuf::from(backup_name);
            write_backup(path, &backup_path)
                .map_err(|e| format!("Failed to create backup: {e}"))?;
            result.backup_path = Some(backup_path);
        }

        // Write through a symlink (synced skills are links) instead of
        // replacing the link with a regular file.
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        write_atomically(&target, &new_content)
            .map_err(|e| format!("Failed to write changes: {e}"))?;
    }

    Ok(result)
}

/// Returns the frontmatter block without its top-level `name` and
/// `description` entries, so autofix can write fresh ones and leave every
/// other key, and its comments, as the author wrote them. An entry runs from
/// its key line through the indented or blank lines that continue it.
fn without_identity_keys(raw_yaml: &str) -> String {
    let mut kept = String::new();
    let mut skipping = false;
    for line in raw_yaml.lines() {
        let continues_entry = line.trim().is_empty() || line.starts_with([' ', '\t']);
        if skipping && continues_entry {
            continue;
        }
        skipping = ["name", "description"].iter().any(|key| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.trim_start().starts_with(':'))
        });
        if !skipping {
            kept.push_str(line);
            kept.push('\n');
        }
    }
    kept
}

/// Creates a file that was not there before, so nothing is written through a
/// link someone planted under its name. A `private` one is readable only by its
/// owner until it is given other permissions.
fn create_new_file(path: &Path, private: bool) -> std::io::Result<fs::File> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    options.open(path)
}

/// Copies `path`, with its permissions, to `backup` unless there is one
/// already: a second run must not replace the original with a changed copy.
///
/// # Errors
/// Fails when the copy fails, and when `backup` is a link to nothing, which
/// is not a backup. A partial copy is removed.
pub fn write_backup(path: &Path, backup: &Path) -> std::io::Result<()> {
    let mut original = fs::File::open(path)?;
    let mut copy = match create_new_file(backup, true) {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && backup.exists() => return Ok(()),
        created => created?,
    };
    let copied = (|| {
        std::io::copy(&mut original, &mut copy)?;
        copy.set_permissions(original.metadata()?.permissions())
    })();
    if copied.is_err() {
        drop(copy);
        let _ = fs::remove_file(backup);
    }
    copied
}

/// Numbers the temp files of [`write_atomically`].
static TEMP_FILES: AtomicU32 = AtomicU32::new(0);

/// How many names [`write_atomically`] tries for its temp file.
const TEMP_NAME_TRIES: usize = 8;

/// Replaces `path` with `content` so a reader sees either the old file or the
/// new one, never a truncated mix: the bytes go to a sibling temp file, which
/// takes the original's permissions, is flushed, and is renamed over it.
///
/// The temp file is always a new one. A name already taken, by a crashed run
/// or a planted link, is left alone and the next one tried.
///
/// # Errors
/// Fails when no temp file can be created or the write fails; `path` is then
/// unchanged.
pub fn write_atomically(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Write};

    let file_name = path
        .file_name()
        .ok_or_else(|| Error::other("path has no file name"))?;
    let original = fs::metadata(path).ok();
    let mut tries = 0;
    let (tmp_path, mut tmp) = loop {
        let mut tmp_name = std::ffi::OsString::from(".");
        tmp_name.push(file_name);
        tmp_name.push(format!(
            ".autofix-{}-{}.tmp",
            std::process::id(),
            TEMP_FILES.fetch_add(1, Ordering::Relaxed)
        ));
        let tmp_path = path.with_file_name(tmp_name);
        tries += 1;
        match create_new_file(&tmp_path, original.is_some()) {
            Ok(tmp) => break (tmp_path, tmp),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && tries < TEMP_NAME_TRIES => {}
            Err(e) => {
                let problem = format!("could not create {}: {e}", tmp_path.display());
                return Err(Error::new(e.kind(), problem));
            }
        }
    };

    let written = (|| {
        if let Some(original) = original {
            tmp.set_permissions(original.permissions())?;
        }
        tmp.write_all(content.as_bytes())?;
        tmp.sync_all()?;
        drop(tmp);
        fs::rename(&tmp_path, path)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    written
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_derive_name_from_path() {
        assert_eq!(
            derive_name_from_path(Path::new("/skills/my-skill.md")),
            "my-skill"
        );
        assert_eq!(
            derive_name_from_path(Path::new("/skills/test-skill/SKILL.md")),
            "test-skill"
        );
    }

    #[test]
    fn test_derive_description_from_content() {
        let content = "# My Skill\n\nThis does something useful.";
        assert_eq!(derive_description_from_content(content), "My Skill");

        let content2 = "This is the first line.\n\n# Heading";
        assert_eq!(
            derive_description_from_content(content2),
            "This is the first line."
        );
    }

    #[test]
    fn test_autofix_no_frontmatter() {
        let content = "# My Skill\nSome content here.";
        let options = AutofixOptions::default();
        let result =
            autofix_frontmatter(Path::new("/test/my-skill.md"), content, &options).unwrap();

        assert!(result.modified);
        assert!(result.content.starts_with("---\n"));
        assert!(result.content.contains("name: my-skill"));
    }

    #[test]
    fn test_autofix_missing_name() {
        let content = "---\ndescription: Has description\n---\n# Content";
        let options = AutofixOptions::default();
        let result = autofix_frontmatter(Path::new("/test/skill.md"), content, &options).unwrap();

        assert!(result.modified);
        assert!(result.changes.iter().any(|c| c.contains("Added name")));
    }

    #[test]
    fn test_truncate_description() {
        let long = "a".repeat(600);
        let truncated = truncate_description(&long);
        assert_eq!(truncated.len(), MAX_DESCRIPTION_LENGTH);
        assert!(truncated.ends_with("..."));
    }

    #[test]
    fn test_to_kebab_case() {
        assert_eq!(to_kebab_case("My Cool Skill"), "my-cool-skill");
        assert_eq!(to_kebab_case("already-kebab"), "already-kebab");
        assert_eq!(to_kebab_case("CamelCase"), "camelcase");
        assert_eq!(to_kebab_case("with  spaces"), "with-spaces");
        assert_eq!(to_kebab_case("--leading-trailing--"), "leading-trailing");
    }

    #[test]
    fn test_scaffold_body_short_content() {
        let body = "Some skill stuff.";
        let (scaffolded, changes) = scaffold_body(body, "do something useful");
        assert!(!changes.is_empty());
        assert!(scaffolded.contains("## Overview"));
        assert!(scaffolded.contains("## Instructions"));
        assert!(scaffolded.contains("## When to Use"));
        assert!(scaffolded.contains("## Output Format"));
        assert!(scaffolded.contains("do something useful"));
    }

    #[test]
    fn test_scaffold_body_already_complete() {
        let body = "This is a well-written skill with plenty of content. \
            It has many words already and does not need scaffolding. \
            The body is long enough to pass the minimum word count threshold easily.";
        let (scaffolded, changes) = scaffold_body(body, "test");
        assert!(changes.is_empty());
        assert_eq!(scaffolded, body);
    }

    #[test]
    fn test_scaffold_preserves_existing_sections() {
        let body = "## Instructions\n\n1. Do the thing\n2. Check the result";
        let (scaffolded, changes) = scaffold_body(body, "a skill");
        // Should add When to Use and Output Format but NOT Instructions or Overview (has heading)
        assert!(scaffolded.contains("## When to Use"));
        assert!(scaffolded.contains("## Output Format"));
        assert!(!changes.iter().any(|c| c.contains("Instructions")));
        assert!(!changes.iter().any(|c| c.contains("Overview")));
    }

    #[test]
    fn test_autofix_scaffolds_short_body() {
        let content = "---\nname: cool-skill\ndescription: does everything\n---\n\nShort body.";
        let options = AutofixOptions::default();
        let result =
            autofix_frontmatter(Path::new("/test/cool-skill.md"), content, &options).unwrap();
        assert!(result.modified);
        assert!(result.content.contains("## Instructions"));
        assert!(result.changes.iter().any(|c| c.contains("Instructions")));
    }

    #[test]
    fn test_truncate_name_multibyte_utf8() {
        // A name with multi-byte UTF-8 characters that exceeds MAX_NAME_LENGTH chars.
        // The old byte-index slice `name[..MAX_NAME_LENGTH]` would panic at a non-char
        // boundary; the fixed `chars().take()` must handle this safely.
        let prefix = "skill-";
        let multibyte_padding = "あ".repeat(MAX_NAME_LENGTH); // each あ is 3 bytes
        let long_name = format!("{prefix}{multibyte_padding}");
        assert!(long_name.chars().count() > MAX_NAME_LENGTH);

        let content = format!(
            "---\nname: {long_name}\ndescription: test multibyte\n---\n\n\
             Lots of content here to avoid scaffolding. This body has enough words \
             to pass the minimum threshold for body completeness checks."
        );
        let options = AutofixOptions::default();
        let result = autofix_frontmatter(Path::new("/test/skill.md"), &content, &options).unwrap();
        assert!(result.modified);
        assert!(result.changes.iter().any(|c| c.contains("Truncated name")));
        // Verify the truncated name is valid UTF-8 and within limits
        let fm_start = result.content.find("name: ").unwrap() + 6;
        let fm_end = result.content[fm_start..].find('\n').unwrap() + fm_start;
        let truncated_name = &result.content[fm_start..fm_end];
        assert!(truncated_name.chars().count() <= MAX_NAME_LENGTH);
        assert!(truncated_name.is_ascii() || truncated_name.contains('あ'));
    }

    #[test]
    fn test_autofix_normalizes_name_to_kebab() {
        let content = "---\nname: My Cool Skill\ndescription: a skill\n---\n\nLots of content here to avoid scaffolding. This body has enough words to pass the minimum threshold for body completeness checks.";
        let options = AutofixOptions::default();
        let result = autofix_frontmatter(Path::new("/test/skill.md"), content, &options).unwrap();
        assert!(result.modified);
        assert!(result.content.contains("name: my-cool-skill"));
        assert!(result.changes.iter().any(|c| c.contains("kebab-case")));
    }

    /// A kill or a full disk during an in-place `fs::write` leaves a truncated
    /// SKILL.md. The fix writes a sibling file and renames it over the
    /// original, which shows up as a new inode, with the mode carried over.
    #[cfg(unix)]
    #[test]
    fn autofix_replaces_the_file_by_rename_and_keeps_its_mode() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let skill_path = temp_dir.path().join("SKILL.md");
        let content = "# My Skill\nShort body only.";
        fs::write(&skill_path, content).unwrap();
        fs::set_permissions(&skill_path, fs::Permissions::from_mode(0o640)).unwrap();
        let inode_before = fs::metadata(&skill_path).unwrap().ino();

        let options = AutofixOptions {
            write_changes: true,
            ..Default::default()
        };
        let result = autofix_frontmatter(&skill_path, content, &options).unwrap();
        assert!(result.modified);

        let meta = fs::metadata(&skill_path).unwrap();
        assert_ne!(
            meta.ino(),
            inode_before,
            "the skill must be replaced by rename, not rewritten in place"
        );
        assert_eq!(meta.permissions().mode() & 0o777, 0o640);
        assert_eq!(fs::read_to_string(&skill_path).unwrap(), result.content);
        let leftovers: Vec<_> = fs::read_dir(temp_dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n != "SKILL.md")
            .collect();
        assert!(
            leftovers.is_empty(),
            "no temp file may remain: {leftovers:?}"
        );
    }

    /// Verifies autofix creates backups with the `.md.bak` naming convention.
    ///
    /// Given: A skill file that needs fixing, with create_backup and write_changes enabled
    /// When: autofix_frontmatter is called
    /// Then: A backup file is created with `.md.bak` extension
    #[test]
    fn test_autofix_backup_uses_md_bak_extension() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let skill_path = temp_dir.path().join("SKILL.md");

        // Write a skill that needs fixing (missing description for Codex)
        let content = "# My Skill\nShort body only.";
        fs::write(&skill_path, content).unwrap();

        let options = AutofixOptions {
            create_backup: true,
            write_changes: true,
            ..Default::default()
        };

        let result = autofix_frontmatter(&skill_path, content, &options).unwrap();
        assert!(result.modified, "Autofix should modify the skill");
        assert!(
            result.backup_path.is_some(),
            "Backup path should be set when create_backup is true"
        );

        let backup_path = result.backup_path.unwrap();
        assert!(
            backup_path.exists(),
            "Backup file should exist on disk at {:?}",
            backup_path
        );

        let backup_ext = backup_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        assert!(
            backup_ext.ends_with(".md.bak"),
            "Backup should use .md.bak extension, got: {}",
            backup_ext
        );

        // Verify backup contains original content
        let backup_content = fs::read_to_string(&backup_path).unwrap();
        assert_eq!(
            backup_content, content,
            "Backup should contain the original content"
        );
    }

    const LONG_BODY: &str =
        "Lots of content here to avoid scaffolding. This body has enough words \
         to pass the minimum threshold for body completeness checks, and then a few more words.";

    #[test]
    fn autofix_truncates_multibyte_description_on_a_char_boundary() {
        // 'é' is two bytes, so byte index 497 falls inside a character.
        let desc = "é".repeat(MAX_DESCRIPTION_LENGTH + 100);
        let content = format!("---\nname: s\ndescription: {desc}\n---\n\n{LONG_BODY}");
        let result = autofix_frontmatter(
            Path::new("/t/s/SKILL.md"),
            &content,
            &AutofixOptions::default(),
        )
        .unwrap();
        let fm = parse_frontmatter(&result.content)
            .unwrap()
            .frontmatter
            .unwrap();
        let fixed = fm.description.unwrap();
        assert_eq!(fixed.chars().count(), MAX_DESCRIPTION_LENGTH);
        assert!(fixed.ends_with("..."));
    }

    #[test]
    fn autofix_leaves_a_cjk_description_within_the_char_limit_alone() {
        let desc = "あ".repeat(400); // 1,200 bytes but 400 characters
        let content = format!("---\nname: s\ndescription: {desc}\n---\n\n{LONG_BODY}");
        let result = autofix_frontmatter(
            Path::new("/t/s/SKILL.md"),
            &content,
            &AutofixOptions::default(),
        )
        .unwrap();
        let fm = parse_frontmatter(&result.content)
            .unwrap()
            .frontmatter
            .unwrap();
        assert_eq!(fm.description.as_deref(), Some(desc.as_str()));
        assert!(
            !result
                .changes
                .iter()
                .any(|c| c.starts_with("Truncated description")),
            "changes: {:?}",
            result.changes
        );
    }

    #[test]
    fn autofix_keeps_version_and_depends_fields() {
        let content = format!(
            "---\nname: My Skill\n# pinned for the release\nversion: 1.2.3\ndescription: does it\n\
             depends:\n  - base-skill\nallowed-tools: Read\nmodel: opus\n---\n\n{LONG_BODY}"
        );
        let result = autofix_frontmatter(
            Path::new("/t/s/SKILL.md"),
            &content,
            &AutofixOptions::default(),
        )
        .unwrap();
        assert!(result.modified);
        let fm = parse_frontmatter(&result.content)
            .unwrap()
            .frontmatter
            .unwrap();
        assert_eq!(fm.name.as_deref(), Some("my-skill"));
        assert_eq!(fm.description.as_deref(), Some("does it"));
        assert_eq!(fm.version.as_deref(), Some("1.2.3"));
        assert!(fm.extra.contains_key("depends"));
        assert!(fm.extra.contains_key("allowed-tools"));
        assert!(fm.extra.contains_key("model"));
        assert!(result.content.contains("# pinned for the release"));
    }

    #[test]
    fn autofix_replaces_a_multiline_description_without_leaving_its_continuation() {
        let long = "word ".repeat(120);
        let content = format!(
            "---\nname: s\ndescription: |\n  {long}\n  second line\nlicense: MIT\n---\n\n{LONG_BODY}"
        );
        let result = autofix_frontmatter(
            Path::new("/t/s/SKILL.md"),
            &content,
            &AutofixOptions::default(),
        )
        .unwrap();
        assert!(result.modified);
        let fm = parse_frontmatter(&result.content)
            .unwrap()
            .frontmatter
            .unwrap();
        assert_eq!(
            fm.description.unwrap().chars().count(),
            MAX_DESCRIPTION_LENGTH
        );
        assert!(fm.extra.contains_key("license"));
        assert!(!result.content.contains("second line"));
    }

    #[test]
    fn derived_description_skips_fenced_code() {
        let content = "```rust\nfn main(){}\n```\nReal description here.";
        assert_eq!(
            derive_description_from_content(content),
            "Real description here."
        );
    }

    #[test]
    fn autofix_reports_unterminated_frontmatter() {
        let content = "---\nname: s\ndescription: d\n\n# Body";
        let outcome = autofix_frontmatter(
            Path::new("/t/s/SKILL.md"),
            content,
            &AutofixOptions::default(),
        );
        assert!(outcome.is_err(), "{outcome:?}");
    }

    #[test]
    fn autofix_backup_appends_bak_and_keeps_the_first_backup() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let skill_path = temp_dir.path().join("skill.markdown");
        let original = "# My Skill\nShort body only.";
        fs::write(&skill_path, original).unwrap();
        let options = AutofixOptions {
            create_backup: true,
            write_changes: true,
            ..Default::default()
        };
        let first = autofix_frontmatter(&skill_path, original, &options).unwrap();
        let backup = first.backup_path.unwrap();
        assert_eq!(backup, temp_dir.path().join("skill.markdown.bak"));

        // A second run on the fixed file must not replace the original backup.
        autofix_frontmatter(&skill_path, original, &options).unwrap();
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);
    }

    #[cfg(unix)]
    #[test]
    fn autofix_writes_through_a_symlinked_skill() {
        use tempfile::TempDir;

        let temp_dir = TempDir::new().unwrap();
        let target = temp_dir.path().join("source.md");
        let link = temp_dir.path().join("SKILL.md");
        let content = "# My Skill\nShort body only.";
        fs::write(&target, content).unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let options = AutofixOptions {
            write_changes: true,
            ..Default::default()
        };
        let result = autofix_frontmatter(&link, content, &options).unwrap();
        assert!(fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(fs::read_to_string(&target).unwrap(), result.content);
    }

    #[test]
    fn kebab_case_lowercases_unicode_and_never_returns_empty() {
        assert_eq!(to_kebab_case("ÉCOLE"), "école");
        let result = autofix_frontmatter(
            Path::new("/t/fallback-name/SKILL.md"),
            "---\nname: \"!!!\"\ndescription: d\n---\n\n# Body",
            &AutofixOptions::default(),
        )
        .unwrap();
        let fm = parse_frontmatter(&result.content)
            .unwrap()
            .frontmatter
            .unwrap();
        assert_eq!(fm.name.as_deref(), Some("fallback-name"));
    }

    /// A hard link still holding the old bytes shows the file was replaced
    /// by a rename, not truncated and rewritten in place, where a crash
    /// mid-write leaves the only copy cut short.
    #[cfg(unix)]
    #[test]
    fn write_atomically_replaces_the_file_instead_of_rewriting_it_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::write(&path, "old").unwrap();
        let link = dir.path().join("link");
        std::fs::hard_link(&path, &link).unwrap();

        write_atomically(&path, "new").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&link).unwrap(), "old");
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n != "SKILL.md" && n != "link")
            .collect();
        assert!(leftovers.is_empty(), "temp file left behind: {leftovers:?}");
    }

    /// Someone who can write to the directory may plant a link under the
    /// temp file's name; the write must not go through it.
    #[cfg(unix)]
    #[test]
    fn write_atomically_does_not_write_through_a_planted_link() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        let path = dir.path().join("SKILL.md");
        let pid = std::process::id();
        // More than all tests of this process use.
        let planted: Vec<_> = (0..512)
            .map(|n| dir.path().join(format!(".SKILL.md.autofix-{pid}-{n}.tmp")))
            .collect();
        for link in &planted {
            std::os::unix::fs::symlink(&victim, link).unwrap();
        }

        let error = write_atomically(&path, "new").unwrap_err();

        assert!(error.to_string().contains(".autofix-"), "{error}");
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(!path.exists());
        assert!(planted.iter().all(|link| link.is_symlink()));
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    /// A crashed run whose process id is in use again must not block writes.
    #[test]
    fn write_atomically_steps_over_a_leftover_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        let next = TEMP_FILES.load(Ordering::Relaxed);
        let left = dir.path().join(format!(
            ".SKILL.md.autofix-{}-{next}.tmp",
            std::process::id()
        ));
        std::fs::write(&left, "left over").unwrap();

        write_atomically(&path, "new").unwrap();

        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&left).unwrap(), "left over");
    }

    #[test]
    fn write_atomically_removes_its_temp_file_when_it_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        std::fs::create_dir(&path).unwrap();

        assert!(write_atomically(&path, "new").is_err());

        assert_eq!(names_in(dir.path()), ["SKILL.md"]);
    }

    /// Windows may refuse a rename over a file another thread is replacing.
    #[cfg(unix)]
    #[test]
    fn write_atomically_can_be_used_by_two_threads_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("SKILL.md");
        let texts = ["a".repeat(4096), "b".repeat(4096)];

        std::thread::scope(|scope| {
            for text in &texts {
                scope.spawn(|| {
                    for _ in 0..20 {
                        write_atomically(&path, text).unwrap();
                    }
                });
            }
        });

        assert!(texts.contains(&std::fs::read_to_string(&path).unwrap()));
        assert_eq!(names_in(dir.path()), ["SKILL.md"]);
    }

    /// The original may be private, and its copy must not be readable by
    /// others even for a moment.
    #[cfg(unix)]
    #[test]
    fn a_private_file_is_private_from_the_start() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new");

        let file = create_new_file(&path, true).unwrap();

        assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
        assert!(create_new_file(&path, true).is_err());
    }

    #[test]
    fn a_backup_is_made_once() {
        let dir = tempfile::tempdir().unwrap();
        let (path, backup) = (dir.path().join("a.md"), dir.path().join("a.md.bak"));
        std::fs::write(&path, "first").unwrap();
        let mut readonly = std::fs::metadata(&path).unwrap().permissions();
        readonly.set_readonly(true);
        std::fs::set_permissions(&path, readonly.clone()).unwrap();

        write_backup(&path, &backup).unwrap();
        assert_eq!(std::fs::metadata(&backup).unwrap().permissions(), readonly);

        let other = dir.path().join("b.md");
        std::fs::write(&other, "second").unwrap();
        write_backup(&other, &backup).unwrap();
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "first");
    }

    #[cfg(unix)]
    #[test]
    fn a_backup_is_not_written_through_a_dangling_link() {
        let dir = tempfile::tempdir().unwrap();
        let (path, backup) = (dir.path().join("a.md"), dir.path().join("a.md.bak"));
        let elsewhere = dir.path().join("elsewhere");
        std::fs::write(&path, "text").unwrap();
        std::os::unix::fs::symlink(&elsewhere, &backup).unwrap();

        assert!(write_backup(&path, &backup).is_err());

        assert!(!elsewhere.exists());
        assert!(backup.is_symlink());
    }
}
