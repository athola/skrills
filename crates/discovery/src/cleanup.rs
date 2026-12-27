//! Which installed skills could be removed, and which must not be.
//!
//! Nothing here deletes. `skrills prune` and the dashboard both decide from
//! these functions, so what one suggests the other does not contradict.

use crate::types::{SkillMeta, SkillSource};
use anyhow::Context;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// Why a plugin's skill is not deleted.
pub const PLUGIN_REASON: &str = "managed by a plugin; the next plugin update would restore it";
/// Why a sync mirror's skill is not deleted.
pub const MIRROR_REASON: &str = "a sync mirror; the next sync would recreate it";
/// Why a skill of a tool whose sessions are not read is not deleted as unused.
pub const UNRECORDED_REASON: &str = "no use is recorded for Cursor or Copilot, so it may be in use";
/// Days without a recorded use after which a skill counts as unused.
pub const DEFAULT_UNUSED_DAYS: u32 = 90;
/// Files larger than this are not compared for copies.
const MAX_COMPARED_BYTES: u64 = 1024 * 1024;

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
    /// Whether no use at or after `cutoff` is recorded. `Never` is stale, though
    /// a use may have gone unrecorded; an undated use might be recent, so it is
    /// not.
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
            // Reduced as `record` reduces a name.
            .map(|name| name.rsplit(':').next().unwrap_or(name))
            .filter_map(|name| self.0.get(&name.to_ascii_lowercase()))
            .fold(LastUse::Never, |latest, &use_| latest.or(use_))
    }
}

/// Whether the tool that loads `skill` records loads that are read here. Only
/// Claude Code and Codex sessions are; for the rest, no recorded use says
/// nothing.
pub fn records_usage(skill: &SkillMeta) -> bool {
    if matches!(skill.source, SkillSource::Cursor | SkillSource::Copilot) {
        return false;
    }
    // By path too: a `--skill-dir` root carries no tool's label.
    let parts: Vec<_> = skill.path.iter().collect();
    !parts
        .iter()
        .any(|part| *part == ".cursor" || *part == ".copilot")
        && !parts
            .windows(2)
            .any(|pair| pair[0] == ".config" && pair[1] == "copilot")
}

fn dir_name(skill: &SkillMeta) -> Option<&str> {
    skill.path.parent()?.file_name()?.to_str()
}

/// Why a skill is suggested for cleanup, strongest evidence first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CleanupReason {
    /// A newer version of the same plugin is beside it, and this one is not
    /// recorded as installed.
    OldVersion,
    /// Another skill for the same tool has its name and content.
    Copy,
    /// No readable description, so an agent cannot select it, and not used
    /// within the window.
    NoDescription,
    /// Not used within the window.
    Unused,
}

/// A skill suggested for cleanup.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct CleanupItem<'a> {
    /// The skill.
    pub skill: &'a SkillMeta,
    /// Why it is suggested.
    pub reason: CleanupReason,
    /// Its last recorded use.
    pub last_use: LastUse,
    /// What makes the skill redundant: for [`CleanupReason::OldVersion`] the
    /// directory of the plugin's version to keep, for [`CleanupReason::Copy`]
    /// the skill file it copies, and `None` for the other reasons.
    pub kept: Option<PathBuf>,
}

/// [`suggest_cleanup_with`] without knowing which plugin versions are
/// installed, so the newest one is taken to be.
pub fn suggest_cleanup<'a>(
    skills: &'a [SkillMeta],
    uses: &LastUses,
    cutoff: u64,
) -> Vec<CleanupItem<'a>> {
    suggest_cleanup_with(skills, uses, cutoff, &[])
}

/// Skills worth reviewing for removal, by reason and then path. Each skill is
/// listed once, under its first reason.
///
/// `installed` holds the plugin directories the CLIs load, from
/// [`installed_plugins`]: none of their skills is an old version.
///
/// A skill that [`removal_refusal`] protects is left out, except in an old
/// plugin version, which the plugin manager removes. With no recorded use at
/// all, every skill would look unused, so [`CleanupReason::Unused`] is not
/// suggested.
pub fn suggest_cleanup_with<'a>(
    skills: &'a [SkillMeta],
    uses: &LastUses,
    cutoff: u64,
    installed: &[PathBuf],
) -> Vec<CleanupItem<'a>> {
    let versions: Vec<_> = skills
        .iter()
        .map(|skill| PluginVersion::of(&skill.path))
        .collect();
    let is_installed: Vec<bool> = skills
        .iter()
        .map(|skill| installed.iter().any(|dir| skill.path.starts_with(dir)))
        .collect();
    // Each plugin's version to keep: the newest installed one, or without a
    // record the newest.
    let mut current: HashMap<&Path, (bool, &PluginVersion)> = HashMap::new();
    for (version, &installed) in versions.iter().zip(&is_installed) {
        let Some(version) = version else { continue };
        current
            .entry(&version.plugin)
            .and_modify(|(best_installed, best)| {
                if (installed, &version.numbers) > (*best_installed, &best.numbers) {
                    (*best_installed, *best) = (installed, version);
                }
            })
            .or_insert((installed, version));
    }
    let newer_version = |at: usize| {
        let version = versions[at].as_ref().filter(|_| !is_installed[at])?;
        let (_, kept) = current.get(version.plugin.as_path())?;
        (kept.numbers > version.numbers).then(|| kept.dir.clone())
    };
    // Of several copies, the installed plugin's is the one that gets updates,
    // then the newest plugin's; ties go to the first path.
    let keep_rank = |at: usize| {
        (
            is_installed[at],
            versions[at].as_ref().map(|version| &version.numbers),
            std::cmp::Reverse(&skills[at].path),
        )
    };

    let mut same_name: HashMap<_, Vec<usize>> = HashMap::new();
    for (at, skill) in skills.iter().enumerate() {
        // An old version is suggested itself, so it cannot be the copy to keep.
        if newer_version(at).is_none() {
            same_name.entry(tool_and_name(skill)).or_default().push(at);
        }
    }
    let mut originals: HashMap<usize, &Path> = HashMap::new();
    for group in same_name.into_values().filter(|group| group.len() > 1) {
        let mut same_file: HashMap<Vec<u8>, Vec<usize>> = HashMap::new();
        for at in group {
            if let Some(bytes) = file_bytes(&skills[at].path) {
                same_file.entry(bytes).or_default().push(at);
            }
        }
        for copies in same_file.into_values() {
            let Some(kept) = copies.iter().copied().max_by_key(|&at| keep_rank(at)) else {
                continue;
            };
            let kept = skills[kept].path.as_path();
            originals.extend(copies.into_iter().map(|at| (at, kept)));
        }
    }

    let all_dirs: Vec<&Path> = skills.iter().filter_map(|s| s.path.parent()).collect();
    let mut items: Vec<_> = skills
        .iter()
        .enumerate()
        .filter_map(|(at, skill)| {
            let last_use = uses.of(skill);
            let stale = last_use.is_stale(cutoff) && records_usage(skill);
            let original = originals.get(&at).filter(|path| **path != skill.path);
            let (reason, kept) = if let Some(newer) = newer_version(at) {
                (CleanupReason::OldVersion, Some(newer))
            } else if let Some(original) = original {
                (CleanupReason::Copy, Some(original.to_path_buf()))
            } else if stale && !skill.has_valid_description() {
                (CleanupReason::NoDescription, None)
            } else if stale && !uses.is_empty() {
                (CleanupReason::Unused, None)
            } else {
                return None;
            };
            if reason != CleanupReason::OldVersion && removal_refusal(skill, &all_dirs).is_some() {
                return None;
            }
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

/// The install directories recorded in `plugins/installed_plugins.json` under
/// Claude Code's directory, for every scope. Empty if there is no such file.
///
/// # Errors
/// Returns an error if the file cannot be read or is not valid JSON: taking
/// that for "nothing installed" would let an installed version look old.
pub fn installed_plugins(claude_dir: &Path) -> crate::Result<Vec<PathBuf>> {
    let path = claude_dir.join("plugins/installed_plugins.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("could not read {}", path.display())),
    };
    let records: serde_json::Value = serde_json::from_str(&text)
        .with_context(|| format!("could not parse {}", path.display()))?;
    let plugins = records["plugins"].as_object().into_iter().flatten();
    let mut dirs = Vec::new();
    for (_, record) in plugins {
        // A list with one record per scope; older files hold a single record.
        let records = record
            .as_array()
            .map_or(std::slice::from_ref(record), Vec::as_slice);
        for dir in records.iter().filter_map(|r| r["installPath"].as_str()) {
            let dir = PathBuf::from(dir);
            // Skills may be found under the resolved path instead.
            dirs.extend(dir.canonicalize().ok().filter(|real| *real != dir));
            dirs.push(dir);
        }
    }
    Ok(dirs)
}

/// Which of Cursor and Copilot are installed and also load the skill in
/// `skill_dir` from a shared folder. They record no use, so it may be in use
/// there.
pub fn may_be_used_by(skill_dir: &Path, home: &Path) -> Vec<&'static str> {
    let under = |dir: &str| skill_dir.starts_with(home.join(dir));
    let shared = under(".agents/skills");
    let mut users = Vec::new();
    if (shared || under(".claude/skills") || under(".codex/skills"))
        && home.join(".cursor").is_dir()
    {
        users.push("Cursor");
    }
    if shared
        && [
            crate::copilot_config_root(home),
            home.join(".copilot"),
            home.join(".config/copilot"),
        ]
        .iter()
        .any(|dir| dir.is_dir())
    {
        users.push("Copilot");
    }
    users
}

/// Skills that share these may be copies. Copies in two tools' directories are
/// what sync makes, and each tool needs its own.
fn tool_and_name(skill: &SkillMeta) -> (PathBuf, String) {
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
    let name = dir_name(skill).unwrap_or(&skill.name).to_ascii_lowercase();
    (skill.path.iter().take(end).collect(), name)
}

fn file_bytes(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    (meta.is_file() && meta.len() <= MAX_COMPARED_BYTES)
        .then(|| std::fs::read(path).ok())
        .flatten()
}

/// The plugin and version of a path in a plugin cache, laid out as
/// `plugins/cache/<marketplace>/<plugin>/<version>/`.
struct PluginVersion {
    plugin: PathBuf,
    /// The version's own directory, as it is named.
    dir: PathBuf,
    numbers: Vec<u64>,
}

impl PluginVersion {
    /// `None` outside a cache, and for versions that are not dotted numbers,
    /// such as commit hashes, which have no order.
    fn of(path: &Path) -> Option<Self> {
        let parts: Vec<_> = path.iter().collect();
        let at = parts
            .windows(2)
            .position(|pair| pair[0] == "plugins" && pair[1] == "cache")?;
        let numbers = parts
            .get(at + 4)?
            .to_str()?
            .split('.')
            .map(|part| part.parse().ok())
            .collect::<Option<Vec<u64>>>()
            .filter(|numbers| numbers.len() > 1)?;
        Some(Self {
            plugin: parts[..at + 4].iter().collect(),
            dir: parts[..=at + 4].iter().collect(),
            numbers,
        })
    }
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

/// Why another program would undo a change to `skill`: it is part of a plugin
/// or a sync mirror. Judged by its source and by its path, as given and
/// resolved: `--skill-dir ~/.claude/plugins` labels its root as a plain Claude
/// root, and `--skill-dir .` or a symlinked root hides the path, yet the plugin
/// cache sits below them.
fn managed_refusal(skill: &SkillMeta) -> Option<&'static str> {
    match skill.source {
        SkillSource::Mirror => return Some(MIRROR_REASON),
        _ if skill.source.is_managed() => return Some(PLUGIN_REASON),
        _ => {}
    }
    managed_path_refusal(&skill.path).or_else(|| {
        let real = skill.path.parent()?.canonicalize().ok()?;
        managed_path_refusal(&real)
    })
}

/// Whether `skill` is part of a plugin or a sync mirror, which replaces its
/// files, so an edit would be lost.
pub fn is_managed_skill(skill: &SkillMeta) -> bool {
    managed_refusal(skill).is_some()
}

/// Why `skill`'s directory must not be deleted, or `None` when it may be.
pub fn removal_refusal(skill: &SkillMeta, all_dirs: &[&Path]) -> Option<&'static str> {
    if let Some(reason) = managed_refusal(skill) {
        return Some(reason);
    }
    let dir = skill.path.parent()?;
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

    /// Skills on disk, because copies are compared by content and a skill that
    /// cannot be inspected is not suggested.
    struct Home(tempfile::TempDir);

    impl Home {
        fn new() -> Self {
            Self(tempfile::tempdir().unwrap())
        }

        fn at(&self, path: &str) -> PathBuf {
            self.0.path().join(path)
        }

        /// The skill in `dir`, named after it. Equal descriptions give equal
        /// files.
        fn skill(&self, dir: &str, description: Option<&str>) -> SkillMeta {
            let path = self.at(dir).join("SKILL.md");
            std::fs::create_dir_all(self.at(dir)).unwrap();
            std::fs::write(&path, description.unwrap_or("no description")).unwrap();
            SkillMeta {
                name: dir.to_string(),
                path,
                source: SkillSource::Codex,
                root: self.0.path().to_path_buf(),
                // Discovery's hashes cover the mtime, so equal files differ.
                hash: dir.to_string(),
                description: description.map(str::to_string),
                frontmatter_name: None,
            }
        }
    }

    fn uses(entries: &[(&str, Option<u64>)]) -> LastUses {
        let mut uses = LastUses::default();
        for (name, time) in entries {
            uses.record(name, *time);
        }
        uses
    }

    fn reasons_with(
        skills: &[SkillMeta],
        uses: &LastUses,
        installed: &[PathBuf],
    ) -> Vec<(String, CleanupReason)> {
        suggest_cleanup_with(skills, uses, CUTOFF, installed)
            .into_iter()
            .map(|item| (item.skill.name.clone(), item.reason))
            .collect()
    }

    fn reasons(skills: &[SkillMeta], uses: &LastUses) -> Vec<(String, CleanupReason)> {
        reasons_with(skills, uses, &[])
    }

    #[test]
    fn an_older_plugin_version_is_superseded_and_numbers_are_not_compared_as_text() {
        let home = Home::new();
        let old = ".codex/plugins/cache/m/p/1.9.0/skills/a";
        let skills = [
            home.skill(old, Some("d")),
            home.skill(".codex/plugins/cache/m/p/1.10.0/skills/a", Some("new")),
            home.skill(".codex/plugins/cache/m/q/1.0.0/skills/b", Some("other")),
            home.skill(".codex/plugins/cache/m/r/0a1b2c3/skills/c", Some("hash")),
        ];
        let recent = Some(CUTOFF);
        let used = uses(&[("p:a", recent), ("b", recent), ("c", recent)]);
        assert_eq!(
            reasons(&skills, &used),
            [(old.to_string(), CleanupReason::OldVersion)]
        );
        assert_eq!(
            suggest_cleanup(&skills, &used, CUTOFF)[0].kept,
            Some(home.at(".codex/plugins/cache/m/p/1.10.0"))
        );
    }

    #[test]
    fn the_newer_version_is_named_by_its_directory() {
        let home = Home::new();
        let skills = [
            home.skill(".claude/plugins/cache/m/p/2026.01.04/skills/a", Some("1")),
            home.skill(".claude/plugins/cache/m/p/2026.01.05/skills/a", Some("2")),
        ];
        assert_eq!(
            suggest_cleanup(&skills, &uses(&[("a", Some(CUTOFF))]), CUTOFF)[0].kept,
            Some(home.at(".claude/plugins/cache/m/p/2026.01.05"))
        );
    }

    /// A plugin can be pinned or rolled back while a newer version is cached.
    #[test]
    fn the_installed_plugin_version_is_never_old() {
        let home = Home::new();
        let version = |v: &str| format!(".claude/plugins/cache/m/p/{v}/skills/a");
        let skills = [
            home.skill(&version("0.9.0"), Some("0")),
            home.skill(&version("1.0.0"), Some("1")),
            home.skill(&version("1.1.0"), Some("2")),
        ];
        let used = uses(&[("a", Some(CUTOFF))]);
        let installed = [home.at(".claude/plugins/cache/m/p/1.0.0")];
        assert_eq!(
            reasons_with(&skills, &used, &installed),
            [(version("0.9.0"), CleanupReason::OldVersion)]
        );
        assert_eq!(
            suggest_cleanup_with(&skills, &used, CUTOFF, &installed)[0].kept,
            Some(installed[0].clone()),
        );
        // Without a record, the newest is taken for the installed one.
        assert_eq!(reasons(&skills, &used).len(), 2);
    }

    /// Commit hashes have no order, and a dotted version is not newer than one.
    #[test]
    fn the_copy_to_keep_is_the_installed_version() {
        let home = Home::new();
        let used = uses(&[("a", Some(CUTOFF))]);
        for (stale, installed) in [
            ("0a1b2c3", "ffeedd0"),
            ("ffeedd0", "0a1b2c3"),
            ("1.0.0", "ffeedd0"),
        ] {
            let cached =
                |v: &str| format!(".claude/plugins/cache/m/{stale}{installed}/{v}/skills/a");
            let copy = format!(".claude/skills/{stale}{installed}/a");
            let skills = [&copy, &cached(stale), &cached(installed)]
                .map(|dir| home.skill(dir, Some(installed)));
            let records = [skills[2].path.ancestors().nth(3).unwrap().to_path_buf()];
            let suggested = suggest_cleanup_with(&skills, &used, CUTOFF, &records);
            let [item] = &suggested[..] else {
                panic!("{suggested:?}");
            };
            assert_eq!(
                (&item.skill.name, item.reason),
                (&copy, CleanupReason::Copy)
            );
            assert_eq!(item.kept.as_ref(), Some(&skills[2].path));
        }
    }

    #[test]
    fn a_copy_is_redundant_within_a_tool_but_not_across_tools() {
        let home = Home::new();
        let copy = ".codex/skills/a";
        let skills = [
            home.skill(copy, Some("same")),
            home.skill(".codex/plugins/cache/m/p/1.0.0/skills/a", Some("same")),
            home.skill(".claude/skills/a", Some("same")),
            home.skill(".codex/skills/group/a", Some("another job")),
        ];
        let used = uses(&[("a", Some(CUTOFF))]);
        assert_eq!(
            reasons(&skills, &used),
            [(copy.to_string(), CleanupReason::Copy)]
        );
        assert_eq!(
            suggest_cleanup(&skills, &used, CUTOFF)[0].kept.as_ref(),
            Some(&skills[1].path)
        );
    }

    /// The user's edit would be lost.
    #[test]
    fn an_edited_copy_is_not_a_copy() {
        let home = Home::new();
        let skills = [
            home.skill(".claude/skills/a", Some("same")),
            home.skill(".claude/plugins/cache/m/p/1.0.0/skills/a", Some("same")),
        ];
        let used = uses(&[("a", Some(CUTOFF))]);
        assert_eq!(reasons(&skills, &used).len(), 1);
        std::fs::write(&skills[0].path, "same, but edited").unwrap();
        assert!(reasons(&skills, &used).is_empty());
    }

    #[test]
    fn nothing_that_prune_refuses_is_suggested_except_an_old_version() {
        let home = Home::new();
        let old = ".claude/plugins/cache/m/p/1.0.0/skills/b";
        let mine = ".claude/skills/mine";
        let mut skills = vec![
            home.skill(".claude/plugins/cache/m/p/2.0.0/skills/unused", Some("1")),
            home.skill(".claude/plugins/marketplaces/m/skills/undescribed", None),
            home.skill(".codex/skills-mirror/mirrored", Some("2")),
            home.skill(old, Some("3")),
            home.skill(mine, Some("4")),
        ];
        // A directory it cannot look into.
        skills.push(home.skill(".claude/skills/gone", Some("5")));
        std::fs::remove_dir_all(home.at(".claude/skills/gone")).unwrap();
        // Cursor's and Copilot's uses are unknown, described or not.
        skills.push(home.skill(".cursor/skills/undescribed", None));
        assert_eq!(
            reasons(&skills, &uses(&[("other", Some(CUTOFF))])),
            [
                (old.to_string(), CleanupReason::OldVersion),
                (mine.to_string(), CleanupReason::Unused)
            ]
        );
    }

    /// Following every suggestion must not remove the last copy.
    #[test]
    fn a_skill_is_not_a_copy_of_one_in_an_old_plugin_version() {
        let home = Home::new();
        let old = ".codex/plugins/cache/m/p/1.0.0/skills/a";
        let skills = [
            home.skill(".codex/skills/a", Some("same")),
            home.skill(old, Some("same")),
            home.skill(".codex/plugins/cache/m/p/2.0.0/skills/b", Some("other")),
        ];
        let used = uses(&[("a", Some(CUTOFF)), ("b", Some(CUTOFF))]);
        assert_eq!(
            reasons(&skills, &used),
            [(old.to_string(), CleanupReason::OldVersion)]
        );
    }

    #[test]
    fn only_stale_skills_are_undescribed_or_unused() {
        let home = Home::new();
        let skills = [
            home.skill(".codex/skills/notes", None),
            home.skill(".codex/skills/used-notes", None),
            home.skill(".codex/skills/old", Some("d1")),
            home.skill(".codex/skills/undated", Some("d2")),
            home.skill(".codex/skills/at-cutoff", Some("d3")),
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
                    ".codex/skills/notes".to_string(),
                    CleanupReason::NoDescription
                ),
                (".codex/skills/old".to_string(), CleanupReason::Unused),
            ]
        );
    }

    #[test]
    fn without_any_history_nothing_is_called_unused() {
        let home = Home::new();
        let skills = [home.skill(".codex/skills/a", Some("d"))];
        assert!(suggest_cleanup(&skills, &LastUses::default(), CUTOFF).is_empty());
    }

    #[test]
    fn a_namespaced_frontmatter_name_matches_its_uses() {
        let home = Home::new();
        let mut skills = [home.skill(".codex/skills/pensive-shared", Some("d"))];
        skills[0].frontmatter_name = Some("pensive:shared".to_string());
        let used = uses(&[("pensive:shared", Some(CUTOFF))]);
        assert!(reasons(&skills, &used).is_empty());
    }

    #[test]
    fn identical_undescribed_files_are_copies_whatever_their_hashes() {
        let home = Home::new();
        let skills = ["a", "group/a"].map(|dir| home.skill(&format!(".codex/skills/{dir}"), None));
        let used = uses(&[("a", Some(CUTOFF))]);
        assert_eq!(
            reasons(&skills, &used),
            [(skills[1].name.clone(), CleanupReason::Copy)]
        );
    }

    /// Cursor and Copilot sessions are not read, so nothing says their skills
    /// go unused.
    #[test]
    fn a_skill_of_a_tool_without_recorded_usage_is_never_unused() {
        let home = Home::new();
        let mut skills = [
            home.skill(".cursor/skills/a", Some("1")),
            home.skill(".copilot/skills/b", Some("2")),
            home.skill(".config/copilot/skills/c", Some("3")),
            home.skill("elsewhere/d", Some("4")),
            home.skill(".codex/skills/e", Some("5")),
        ];
        skills[3].source = SkillSource::Copilot;
        assert_eq!(
            reasons(&skills, &uses(&[("other", Some(CUTOFF))])),
            [(".codex/skills/e".to_string(), CleanupReason::Unused)]
        );
    }

    #[test]
    fn shared_folders_name_the_installed_tools_that_record_no_use() {
        let _guard = skrills_test_utils::env_guard();
        let _none = skrills_test_utils::set_env_var("COPILOT_HOME", None);
        let _xdg = skrills_test_utils::set_env_var("XDG_CONFIG_HOME", None);
        let home = Home::new();
        let users = |dir: &str| may_be_used_by(&home.at(dir), home.0.path());
        assert!(users(".agents/skills/a").is_empty());

        std::fs::create_dir_all(home.at(".cursor")).unwrap();
        std::fs::create_dir_all(home.at("custom")).unwrap();
        let custom = home.at("custom");
        let _copilot = skrills_test_utils::set_env_var("COPILOT_HOME", custom.to_str());
        assert_eq!(users(".agents/skills/a"), ["Cursor", "Copilot"]);
        assert_eq!(users(".claude/skills/a"), ["Cursor"]);
        assert_eq!(users(".codex/skills/a"), ["Cursor"]);
        assert!(users("project/skills/a").is_empty());
    }

    #[test]
    fn installed_plugins_come_from_the_records_of_every_scope() {
        let home = Home::new();
        let claude = home.at(".claude");
        assert!(installed_plugins(&claude).unwrap().is_empty());

        std::fs::create_dir_all(claude.join("plugins")).unwrap();
        let records = claude.join("plugins/installed_plugins.json");
        std::fs::write(
            &records,
            r#"{"version": 2, "plugins": {
                "p@m": [{"scope": "user", "installPath": "/c/p/1.0.0"},
                        {"scope": "project", "installPath": "/c/p/1.1.0"}],
                "q@m": {"installPath": "/c/q/0a1b2c3"},
                "r@m": [{"scope": "user"}]}}"#,
        )
        .unwrap();
        let mut installed = installed_plugins(&claude).unwrap();
        installed.sort();
        assert_eq!(
            installed,
            ["/c/p/1.0.0", "/c/p/1.1.0", "/c/q/0a1b2c3"].map(PathBuf::from)
        );

        // Not "nothing is installed", which would make versions look old.
        std::fs::write(&records, "{").unwrap();
        assert!(installed_plugins(&claude).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_skill_is_managed_by_its_source_its_path_or_what_the_path_leads_to() {
        let home = Home::new();
        let cached = home.skill(".claude/plugins/cache/m/p/1.0.0/skills/a", Some("d"));
        let mine = home.skill(".claude/skills/mine", Some("d"));
        assert!(is_managed_skill(&cached));
        assert!(!is_managed_skill(&mine));

        std::os::unix::fs::symlink(cached.path.parent().unwrap(), home.at("here")).unwrap();
        let mut linked = cached.clone();
        linked.path = home.at("here/SKILL.md");
        assert!(is_managed_skill(&linked));

        let mut labelled = mine;
        labelled.source = SkillSource::Mirror;
        assert!(is_managed_skill(&labelled));
    }
}
