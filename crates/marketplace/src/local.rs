//! Reading a skill folder on this machine.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{bail, Context, Result};
use skrills_intelligence::registry::{is_hidden, SkillContent, SkillFile, MAX_FILE_BYTES};

/// Files that a system or a script run leaves behind. They are no part of the
/// skill, so they count neither as content nor as a local change.
fn is_leftover(name: &std::ffi::OsStr) -> bool {
    name == ".DS_Store" || name == "__pycache__"
}

/// Reads an installed skill. A hidden file is an error: no install wrote it,
/// so replacing the folder would lose it.
///
/// # Errors
/// A file is a link, cannot be read, or breaks a registry rule.
pub(super) fn read_skill(dir: &Path) -> Result<SkillContent> {
    read(dir, |_| false)
}

/// Reads a skill to publish, without its hidden files.
///
/// # Errors
/// As [`read_skill`], but for hidden files.
pub(super) fn read_source(dir: &Path) -> Result<SkillContent> {
    read(dir, |name| name.to_str().is_some_and(is_hidden))
}

fn read(dir: &Path, skip: impl Fn(&std::ffi::OsStr) -> bool) -> Result<SkillContent> {
    let mut files = BTreeMap::new();
    let walker = walkdir::WalkDir::new(dir)
        .min_depth(1)
        .into_iter()
        .filter_entry(|e| !is_leftover(e.file_name()) && !skip(e.file_name()));
    for entry in walker {
        let entry = entry.with_context(|| format!("could not read {}", dir.display()))?;
        if entry.file_type().is_dir() {
            continue;
        }
        let shown = entry.path().display();
        if !entry.file_type().is_file() {
            bail!("{shown} is a link or a special file, which a registry skill may not have");
        }
        let metadata = std::fs::symlink_metadata(entry.path())?;
        if metadata.len() > MAX_FILE_BYTES as u64 {
            bail!("{shown} is larger than {MAX_FILE_BYTES} bytes");
        }
        let parts: Option<Vec<&str>> = entry
            .path()
            .strip_prefix(dir)?
            .iter()
            .map(|part| part.to_str())
            .collect();
        let Some(parts) = parts else {
            bail!("{shown} has a name that is not UTF-8");
        };
        let bytes =
            std::fs::read(entry.path()).with_context(|| format!("could not read {shown}"))?;
        files.insert(
            parts.join("/"),
            SkillFile {
                bytes,
                executable: is_executable(&metadata),
            },
        );
    }
    Ok(SkillContent::new(files)?)
}

#[cfg(unix)]
fn is_executable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Checks that the skill's own `name` is `name`, and returns its description
/// on one line and its `version`.
///
/// Cursor and OpenCode load a skill only when its name matches its folder,
/// and a different name inside would hide what is being installed.
pub(super) fn check_identity(
    name: &str,
    content: &SkillContent,
) -> Result<(Option<String>, Option<String>)> {
    let text = content.skill_md().context("SKILL.md is not UTF-8")?;
    let frontmatter = skrills_validate::frontmatter::parse_frontmatter(text)
        .map_err(|e| anyhow::anyhow!("SKILL.md: {e}"))?
        .frontmatter
        .unwrap_or_default();
    match frontmatter.name.as_deref() {
        Some(own) if own == name => {}
        Some(own) => bail!(
            "SKILL.md calls the skill '{}', not '{name}'",
            own.escape_debug()
        ),
        None => bail!("SKILL.md has no name in its frontmatter"),
    }
    let description = frontmatter
        .description
        .map(|text| text.split_whitespace().collect::<Vec<_>>().join(" "));
    Ok((description, frontmatter.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leftovers_do_not_change_the_digest_and_hidden_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("scripts")).unwrap();
        std::fs::write(dir.path().join("SKILL.md"), "x").unwrap();
        std::fs::write(dir.path().join("scripts/a.py"), "x").unwrap();
        let before = read_skill(dir.path()).unwrap();
        assert!(before.files().contains_key("scripts/a.py"));

        std::fs::create_dir(dir.path().join("scripts/__pycache__")).unwrap();
        std::fs::write(dir.path().join("scripts/__pycache__/a.pyc"), "x").unwrap();
        std::fs::write(dir.path().join(".DS_Store"), "x").unwrap();
        assert_eq!(read_skill(dir.path()).unwrap().digest(), before.digest());

        std::fs::write(dir.path().join(".env"), "x").unwrap();
        assert!(read_skill(dir.path()).is_err());
        assert_eq!(read_source(dir.path()).unwrap().digest(), before.digest());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("SKILL.md"), "x").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", dir.path().join("notes.md")).unwrap();
        let error = read_skill(dir.path()).unwrap_err().to_string();
        assert!(error.contains("link"), "{error}");
    }
}
