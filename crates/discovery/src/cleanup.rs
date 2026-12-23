//! Which installed skills could be removed, and which must not be.
//!
//! Nothing here deletes. `skrills prune` and the dashboard both decide from
//! these functions, so what one suggests the other does not contradict.

use crate::types::{SkillMeta, SkillSource};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Why a plugin's skill is not deleted.
pub const PLUGIN_REASON: &str = "managed by a plugin; the next plugin update would restore it";
/// Why a sync mirror's skill is not deleted.
pub const MIRROR_REASON: &str = "a sync mirror; the next sync would recreate it";

/// When a skill was last used, as far as the recorded history shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastUse {
    /// No recorded use, which is not the same as "long ago".
    Never,
    /// Used, at a time that could not be read.
    Undated,
    /// Unix time of the latest use.
    At(u64),
}

impl LastUse {
    /// Whether no use at or after `cutoff` is possible. An undated use might
    /// be recent, so it is never stale.
    pub fn is_stale(self, cutoff: u64) -> bool {
        match self {
            LastUse::Never => true,
            LastUse::Undated => false,
            LastUse::At(time) => time < cutoff,
        }
    }

    fn or(self, other: Self) -> Self {
        match (self, other) {
            (LastUse::Undated, _) | (_, LastUse::Undated) => LastUse::Undated,
            (LastUse::Never, use_) | (use_, LastUse::Never) => use_,
            (LastUse::At(a), LastUse::At(b)) => LastUse::At(a.max(b)),
        }
    }
}

/// Last uses by skill name. History names a skill and not its path, so skills
/// that share a name share a record; a `plugin:` prefix and case are ignored.
#[derive(Debug, Clone, Default)]
pub struct LastUses(HashMap<String, LastUse>);

impl LastUses {
    /// Records a use of `name`, at an unknown time if `None`.
    pub fn record(&mut self, name: &str, time: Option<u64>) {
        let name = name.rsplit(':').next().unwrap_or(name);
        let entry = self
            .0
            .entry(name.to_ascii_lowercase())
            .or_insert(LastUse::Never);
        *entry = entry.or(time.map_or(LastUse::Undated, LastUse::At));
    }

    /// Whether nothing was recorded, which says nothing about any skill.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The latest use under the skill's directory or frontmatter name.
    pub fn of(&self, skill: &SkillMeta) -> LastUse {
        [dir_name(skill), skill.frontmatter_name.as_deref()]
            .into_iter()
            .flatten()
            .filter_map(|name| self.0.get(&name.to_ascii_lowercase()))
            .fold(LastUse::Never, |latest, &use_| latest.or(use_))
    }
}

fn dir_name(skill: &SkillMeta) -> Option<&str> {
    skill.path.parent()?.file_name()?.to_str()
}

/// Why a skill is suggested for cleanup, strongest evidence first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupReason {
    /// A newer version of the same plugin is installed beside it.
    OldVersion,
    /// Another skill for the same tool has its name and description.
    Copy,
    /// No readable description, so an agent cannot select it, and not used
    /// within the window.
    NoDescription,
    /// Not used within the window.
    Unused,
}

/// A skill suggested for cleanup.
#[derive(Debug, Clone)]
pub struct CleanupItem<'a> {
    /// The skill.
    pub skill: &'a SkillMeta,
    /// Why it is suggested.
    pub reason: CleanupReason,
    /// Its last recorded use.
    pub last_use: LastUse,
    /// The plugin's newer version directory, or the skill file it copies.
    pub kept: Option<PathBuf>,
}

/// Skills worth reviewing for removal, by reason and then path. Each skill is
/// listed once, under its first reason.
///
/// With no recorded use at all, every skill would look unused, so
/// [`CleanupReason::Unused`] is not suggested.
pub fn suggest_cleanup<'a>(
    skills: &'a [SkillMeta],
    uses: &LastUses,
    cutoff: u64,
) -> Vec<CleanupItem<'a>> {
    let newest = newest_versions(skills);
    let newer_version = |skill: &SkillMeta| {
        let (plugin, version) = plugin_version(&skill.path)?;
        let latest = &newest[&plugin];
        let name: Vec<_> = latest.iter().map(u64::to_string).collect();
        (*latest > version).then(|| plugin.join(name.join(".")))
    };
    let mut copies: HashMap<_, &SkillMeta> = HashMap::new();
    // An old version is suggested itself, so it cannot be the copy to keep.
    for skill in skills.iter().filter(|s| newer_version(s).is_none()) {
        copies
            .entry(copy_key(skill))
            .and_modify(|kept| {
                if keep_rank(skill) > keep_rank(kept) {
                    *kept = skill;
                }
            })
            .or_insert(skill);
    }

    let mut items: Vec<_> = skills
        .iter()
        .filter_map(|skill| {
            let last_use = uses.of(skill);
            let stale = last_use.is_stale(cutoff);
            let original = copies.get(&copy_key(skill)).map(|kept| &kept.path);
            let (reason, kept) = if let Some(newer) = newer_version(skill) {
                (CleanupReason::OldVersion, Some(newer))
            } else if let Some(original) = original.filter(|path| **path != skill.path) {
                (CleanupReason::Copy, Some(original.clone()))
            } else if stale && !skill.has_valid_description() {
                (CleanupReason::NoDescription, None)
            } else if stale && !uses.is_empty() {
                (CleanupReason::Unused, None)
            } else {
                return None;
            };
            Some(CleanupItem {
                skill,
                reason,
                last_use,
                kept,
            })
        })
        .collect();
    items.sort_by(|a, b| (a.reason, &a.skill.path).cmp(&(b.reason, &b.skill.path)));
    items
}

/// Skills with equal keys do the same job for the same tool. Copies in two
/// tools' directories are what sync makes, and each tool needs its own.
/// Without a description only identical files match.
fn copy_key(skill: &SkillMeta) -> (PathBuf, String, &str) {
    let tool: PathBuf = {
        let is_tool = |part: &std::ffi::OsStr| {
            matches!(
                part.to_str(),
                Some(".claude" | ".codex" | ".agents" | ".cursor" | ".copilot")
            )
        };
        let end = skill
            .path
            .iter()
            .position(is_tool)
            .map(|at| at + 1)
            .unwrap_or_else(|| skill.root.iter().count());
        skill.path.iter().take(end).collect()
    };
    let name = dir_name(skill).unwrap_or(&skill.name).to_ascii_lowercase();
    let content = skill.description.as_deref().unwrap_or(&skill.hash);
    (tool, name, content)
}

/// Of several copies, the plugin's newest is the one that gets updates; ties
/// go to the first path.
fn keep_rank(skill: &SkillMeta) -> impl Ord + '_ {
    (
        plugin_version(&skill.path).map(|(_, version)| version),
        std::cmp::Reverse(&skill.path),
    )
}

fn newest_versions(skills: &[SkillMeta]) -> HashMap<PathBuf, Vec<u64>> {
    let mut newest: HashMap<PathBuf, Vec<u64>> = HashMap::new();
    for (plugin, version) in skills.iter().filter_map(|s| plugin_version(&s.path)) {
        let latest = newest.entry(plugin).or_default();
        *latest = std::mem::take(latest).max(version);
    }
    newest
}

/// The plugin directory and version of a path in a plugin cache, laid out as
/// `plugins/cache/<marketplace>/<plugin>/<version>/`. Versions that are not
/// dotted numbers, such as commit hashes, have no order and give `None`.
fn plugin_version(path: &Path) -> Option<(PathBuf, Vec<u64>)> {
    let parts: Vec<_> = path.iter().collect();
    let at = parts
        .windows(2)
        .position(|pair| pair[0] == "plugins" && pair[1] == "cache")?;
    let version = parts.get(at + 4)?.to_str()?;
    let numbers = version
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<Vec<u64>>>()
        .filter(|numbers| numbers.len() > 1)?;
    Some((parts[..at + 4].iter().collect(), numbers))
}

/// The refusal for a path inside a plugin cache, a plugin marketplace or a
/// skills mirror, judged by its components.
fn managed_path_refusal(path: &Path) -> Option<&'static str> {
    let names: Vec<&str> = path
        .components()
        .filter_map(|c| c.as_os_str().to_str())
        .collect();
    let is = |name: &str, wanted: &str| name.eq_ignore_ascii_case(wanted);
    if names
        .windows(2)
        .any(|w| is(w[0], "plugins") && (is(w[1], "cache") || is(w[1], "marketplaces")))
    {
        return Some(PLUGIN_REASON);
    }
    names
        .iter()
        .any(|name| is(name, "skills-mirror"))
        .then_some(MIRROR_REASON)
}

/// Why `skill`'s directory must not be deleted, or `None` when it may be.
///
/// Plugin and mirror skills are recognized by the root's label and by the
/// skill's own path, as given and resolved: `--skill-dir ~/.claude/plugins`
/// labels its root as a plain Claude root, and `--skill-dir .` or a symlinked
/// root hides the path, yet the plugin cache sits below them.
pub fn removal_refusal(skill: &SkillMeta, all_dirs: &[&Path]) -> Option<&'static str> {
    if matches!(skill.source, SkillSource::Cache | SkillSource::Marketplace) {
        return Some(PLUGIN_REASON);
    }
    if matches!(skill.source, SkillSource::Mirror) {
        return Some(MIRROR_REASON);
    }
    if let Some(reason) = managed_path_refusal(&skill.path) {
        return Some(reason);
    }
    let dir = skill.path.parent()?;
    if let Some(reason) = dir
        .canonicalize()
        .ok()
        .and_then(|real| managed_path_refusal(&real))
    {
        return Some(reason);
    }
    if skill.path.file_name().is_none_or(|f| f != "SKILL.md") {
        return Some("not a SKILL.md in its own directory under a skill root");
    }
    if let Some(reason) = dir_refusal(dir, &skill.root) {
        return Some(reason);
    }
    if all_dirs
        .iter()
        .any(|other| *other != dir && other.starts_with(dir))
    {
        return Some("contains another skill, which deleting it would also remove");
    }
    None
}

/// Why the directory `dir` must not be removed as a skill under `root`.
///
/// Run again just before each deletion, so a directory swapped for a symlink
/// between the report and the delete is still refused.
pub fn dir_refusal(dir: &Path, root: &Path) -> Option<&'static str> {
    if dir == root {
        return Some("not a SKILL.md in its own directory under a skill root");
    }
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return Some("directory cannot be inspected");
    };
    if meta.file_type().is_symlink() {
        return Some("symlinked directory; the link target is not skrills' to delete");
    }
    let inside_root = match (dir.canonicalize(), root.canonicalize()) {
        (Ok(real_dir), Ok(real_root)) => real_dir.starts_with(real_root),
        _ => false,
    };
    (!inside_root).then_some("resolves outside its skill root through a symlink")
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUTOFF: u64 = 1_000;

    fn skill(path: &str, description: Option<&str>) -> SkillMeta {
        SkillMeta {
            name: path.to_string(),
            path: PathBuf::from(path).join("SKILL.md"),
            source: SkillSource::Codex,
            root: PathBuf::from("/h/.codex/skills"),
            hash: path.to_string(),
            description: description.map(str::to_string),
            frontmatter_name: None,
        }
    }

    fn uses(entries: &[(&str, Option<u64>)]) -> LastUses {
        let mut uses = LastUses::default();
        for (name, time) in entries {
            uses.record(name, *time);
        }
        uses
    }

    fn reasons(skills: &[SkillMeta], uses: &LastUses) -> Vec<(String, CleanupReason)> {
        suggest_cleanup(skills, uses, CUTOFF)
            .into_iter()
            .map(|item| (item.skill.name.clone(), item.reason))
            .collect()
    }

    #[test]
    fn an_older_plugin_version_is_superseded_and_numbers_are_not_compared_as_text() {
        let old = "/h/.codex/plugins/cache/m/p/1.9.0/skills/a";
        let skills = [
            skill(old, Some("d")),
            skill("/h/.codex/plugins/cache/m/p/1.10.0/skills/a", Some("new")),
            skill("/h/.codex/plugins/cache/m/q/1.0.0/skills/b", Some("other")),
            skill("/h/.codex/plugins/cache/m/r/0a1b2c3/skills/c", Some("hash")),
        ];
        let recent = Some(CUTOFF);
        let used = uses(&[("p:a", recent), ("b", recent), ("c", recent)]);
        assert_eq!(
            reasons(&skills, &used),
            [(old.to_string(), CleanupReason::OldVersion)]
        );
        assert_eq!(
            suggest_cleanup(&skills, &used, CUTOFF)[0].kept.as_deref(),
            Some(Path::new("/h/.codex/plugins/cache/m/p/1.10.0"))
        );
    }

    #[test]
    fn a_copy_is_redundant_within_a_tool_but_not_across_tools() {
        let copy = "/h/.codex/skills/a";
        let skills = [
            skill(copy, Some("same")),
            skill("/h/.codex/plugins/cache/m/p/1.0.0/skills/a", Some("same")),
            skill("/h/.claude/skills/a", Some("same")),
            skill("/h/.codex/skills/group/a", Some("another job")),
        ];
        let used = uses(&[("a", Some(CUTOFF))]);
        assert_eq!(
            reasons(&skills, &used),
            [(copy.to_string(), CleanupReason::Copy)]
        );
        let kept = suggest_cleanup(&skills, &used, CUTOFF)[0]
            .kept
            .clone()
            .unwrap();
        assert!(kept.starts_with("/h/.codex/plugins"), "{kept:?}");
    }

    /// Following every suggestion must not remove the last copy.
    #[test]
    fn a_skill_is_not_a_copy_of_one_in_an_old_plugin_version() {
        let old = "/h/.codex/plugins/cache/m/p/1.0.0/skills/a";
        let skills = [
            skill("/h/.codex/skills/a", Some("same")),
            skill(old, Some("same")),
            skill("/h/.codex/plugins/cache/m/p/2.0.0/skills/b", Some("other")),
        ];
        let used = uses(&[("a", Some(CUTOFF)), ("b", Some(CUTOFF))]);
        assert_eq!(
            reasons(&skills, &used),
            [(old.to_string(), CleanupReason::OldVersion)]
        );
    }

    #[test]
    fn only_stale_skills_are_undescribed_or_unused() {
        let skills = [
            skill("/h/.codex/skills/notes", None),
            skill("/h/.codex/skills/used-notes", None),
            skill("/h/.codex/skills/old", Some("d1")),
            skill("/h/.codex/skills/undated", Some("d2")),
            skill("/h/.codex/skills/at-cutoff", Some("d3")),
        ];
        let used = uses(&[
            ("used-notes", Some(CUTOFF)),
            ("OLD", Some(CUTOFF - 1)),
            ("undated", Some(1)),
            ("undated", None),
            ("at-cutoff", Some(CUTOFF)),
        ]);
        assert_eq!(
            reasons(&skills, &used),
            [
                (
                    "/h/.codex/skills/notes".to_string(),
                    CleanupReason::NoDescription
                ),
                ("/h/.codex/skills/old".to_string(), CleanupReason::Unused),
            ]
        );
    }

    #[test]
    fn without_any_history_nothing_is_called_unused() {
        let skills = [skill("/h/.codex/skills/a", Some("d"))];
        assert!(suggest_cleanup(&skills, &LastUses::default(), CUTOFF).is_empty());
    }
}
