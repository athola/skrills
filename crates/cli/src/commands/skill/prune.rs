use anyhow::{anyhow, bail, Context, Result};
use serde::Serialize;
use skrills_discovery::cleanup::{
    dir_refusal, may_be_used_by, records_usage, removal_refusal, LastUse, LastUses,
    UNRECORDED_REASON,
};
use skrills_discovery::{discover_every_copy, discover_skills, SkillMeta};
use skrills_intelligence::{load_or_build_analytics, CliDirs, Harness, LoadScanner, SkillLoad};
use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use crate::cli::OutputFormat;

use super::profiling::{now_secs, rfc3339};
use super::skill_dir_name;

const SECONDS_PER_DAY: u64 = 86_400;

/// A skill whose recorded use is older than the threshold, or absent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Candidate {
    name: String,
    /// The skill directory, which is what `--apply` removes.
    path: PathBuf,
    /// The skill root `path` was discovered under; deletion re-checks against it.
    #[serde(skip)]
    root: PathBuf,
    /// RFC 3339 time of the last mined use; `None` means no session in the
    /// mined history used the skill, which is not the same as "long ago".
    last_used: Option<String>,
    /// Installed CLIs that load skills from this directory too but record no
    /// use here, so the skill may be in use there.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    may_be_used_by: Vec<&'static str>,
}

/// A skill that is stale by usage but must not be deleted, with the reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Skipped {
    name: String,
    path: PathBuf,
    reason: &'static str,
}

#[derive(Debug, Default, Serialize)]
struct PrunePlan {
    candidates: Vec<Candidate>,
    skipped: Vec<Skipped>,
}

#[derive(Serialize)]
struct SuggestReport<'a> {
    older_than_days: u32,
    /// RFC 3339 time of the oldest mined event, so a reader can judge whether
    /// "never used" covers the whole threshold window.
    history_start: Option<String>,
    /// The same per CLI (`claude`, `codex`): one CLI's old logs say nothing
    /// about another's use.
    history_starts: BTreeMap<&'static str, String>,
    /// Installed CLIs with no dated record, whose use is unknown.
    no_history: Vec<&'static str>,
    /// Transcripts and directories that could not be read in full.
    unread: Vec<Unread>,
    candidates: &'a [Candidate],
    skipped: &'a [Skipped],
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Unread {
    path: PathBuf,
    reason: String,
}

/// How much of the past the session logs cover.
#[derive(Debug, Default)]
struct History {
    /// Unix time each CLI's records start; `None` when the records do not say
    /// which CLI they came from.
    starts: Vec<(Option<Harness>, u64)>,
    /// Installed CLIs with no dated record.
    missing: Vec<Harness>,
    unread: Vec<Unread>,
}

/// `--suggest` (`apply == false`) only reports. `--apply` deletes the same
/// candidates through a snapshot session so `sync-rollback` can restore them,
/// and refuses when session history is too short or incomplete to call a skill
/// unused, unless `ignore_short_history`.
pub(crate) fn handle_prune_command(
    apply: bool,
    older_than_days: u32,
    yes: bool,
    ignore_short_history: bool,
    skill_dirs: Vec<PathBuf>,
    format: OutputFormat,
) -> Result<()> {
    // Checked before any work: a script that forgot `--yes` should fail
    // immediately, not after mining every session log.
    if apply && !yes && !is_interactive() {
        bail!("--apply asks for confirmation and there is no terminal to ask on; pass --yes to skip the prompt");
    }

    let roots = crate::commands::skill_roots_for(&skill_dirs)?;
    let skills = discover_skills(&roots, None)?;
    // Not `skills`, which holds one copy of each: a nested copy of a skill
    // listed elsewhere would go with its parent.
    let every_copy = discover_every_copy(&roots)?;
    let (last_uses, history) = load_usage()?;
    let now = now_secs();
    let mut plan = plan(&skills, &every_copy, &last_uses, now, older_than_days);
    if let Some(home) = dirs::home_dir() {
        for candidate in &mut plan.candidates {
            candidate.may_be_used_by = may_be_used_by(&candidate.path, &home);
        }
    }

    if !apply {
        return print_suggestions(&plan, &history, now, older_than_days, format);
    }
    let caveat = history_caveat(&history, now, older_than_days);
    if let Some(caveat) = &caveat {
        if !plan.candidates.is_empty() && !ignore_short_history {
            bail!(
                "{caveat} Nothing deleted; rerun with --ignore-short-history to delete anyway, \
                 or lower --older-than-days"
            );
        }
    }
    // A snapshot is the only way back, so failing to take one stops the run
    // (sync only warns, because a sync can be repeated; a deletion cannot).
    let snapshot_root = skrills_sync::snapshot::default_root().ok_or_else(|| {
        anyhow!("no home directory, so no snapshot can be taken; nothing deleted")
    })?;
    apply_plan(&plan, yes, caveat.as_deref(), &snapshot_root)
}

/// Why "never used" may be wrong, or `None` when every installed CLI's history
/// was read and covers the whole window.
fn history_caveat(history: &History, now: u64, days: u32) -> Option<String> {
    let cutoff = now.saturating_sub(u64::from(days) * SECONDS_PER_DAY);
    let mut gaps = Vec::new();
    let short: Vec<String> = history
        .starts
        .iter()
        .filter(|(_, start)| *start > cutoff)
        .map(|&(cli, start)| {
            let cli = cli.map_or("Session", Harness::display_name);
            let date = rfc3339(start).map_or_else(|| start.to_string(), |t| t[..10].to_string());
            format!("{cli} history only starts {date}")
        })
        .collect();
    if !short.is_empty() {
        gaps.push(format!(
            "{}, which is less than {days} days ago; \"never used\" may just mean the use \
             predates it.",
            short.join(" and ")
        ));
    }
    for cli in &history.missing {
        gaps.push(format!(
            "{} is installed but has no session history, so a skill may be in use there.",
            cli.display_name()
        ));
    }
    if let Some(first) = history.unread.first() {
        gaps.push(format!(
            "{} session log path(s) could not be read, so a use there is not counted; the first \
             is {} ({}).",
            history.unread.len(),
            first.path.display(),
            first.reason
        ));
    }
    (!gaps.is_empty()).then(|| gaps.join(" "))
}

fn is_interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// Usage mined from session history. Without any, every skill would look
/// unused, so this fails rather than return an empty analysis.
///
/// The cache is not written: `--suggest` must leave the machine unchanged.
fn load_usage() -> Result<(LastUses, History)> {
    let analytics = load_or_build_analytics(false, false)
        .context("Failed to read session history for skill usage")?;
    let mut last_uses = LastUses::default();
    for (name, &time) in &analytics.recency {
        // 0 is a time that could not be parsed.
        last_uses.record(name, Some(time).filter(|&time| time > 0));
    }
    let mut scanner = LoadScanner::default();
    let dirs = dirs::home_dir().map(|home| CliDirs::from_env(&home));
    if let Some(dirs) = &dirs {
        scanner.scan_dirs(dirs, |loads| {
            record_loads(&mut last_uses, loads);
            Ok(())
        })?;
    }
    // A call with no result yet, or ever, may still be a use: keep the skill.
    record_loads(&mut last_uses, scanner.unconfirmed());
    if last_uses.is_empty() {
        let read = dirs.map_or_else(String::new, |dirs| {
            format!(
                " ({}, {})",
                dirs.claude_transcripts().display(),
                dirs.codex_transcripts().display()
            )
        });
        bail!(
            "no skill usage found in session history{read}; without it every skill would look \
             stale, so nothing is suggested"
        );
    }

    let mut history = History {
        starts: scanner
            .history_starts()
            .map(|(cli, start)| (Some(cli), start))
            .collect(),
        unread: scanner
            .unread()
            .map(|(path, reason)| Unread {
                path: path.to_path_buf(),
                reason: reason.to_string(),
            })
            .collect(),
        ..History::default()
    };
    history
        .starts
        .sort_by_key(|(cli, _)| cli.map(Harness::as_str));
    if let Some(dirs) = &dirs {
        history.missing = [
            (Harness::Claude, &dirs.claude),
            (Harness::Codex, &dirs.codex),
        ]
        .into_iter()
        .filter(|(cli, dir)| {
            dir.is_dir() && !history.starts.iter().any(|(seen, _)| *seen == Some(*cli))
        })
        .map(|(cli, _)| cli)
        .collect();
    }
    // The analytics do not say which CLI a use came from, so their range only
    // helps when no transcript gives a time.
    if history.starts.is_empty() {
        let start = analytics.time_range.as_ref().map(|range| range.start);
        history
            .starts
            .extend(start.filter(|&at| at > 0).map(|at| (None, at)));
    }
    Ok((last_uses, history))
}

/// Adds uses the analytics miss, such as slash commands and `SKILL.md` files
/// Codex read through a shell, so a skill used only that way is not stale.
fn record_loads<'a>(last_uses: &mut LastUses, loads: impl IntoIterator<Item = &'a SkillLoad>) {
    for load in loads {
        last_uses.record(&load.skill, load.loaded_at);
    }
}

/// Splits the discovered skills into prune candidates and skills that are
/// stale but protected.
///
/// A skill is stale when its latest recorded use is more than
/// `older_than_days` before `now` (exactly that many days is still fresh), or
/// when none is recorded. A use at an unknown time might be recent, so it
/// keeps the skill. A skill with another of `every_copy` inside it is
/// protected.
fn plan(
    skills: &[SkillMeta],
    every_copy: &[SkillMeta],
    last_uses: &LastUses,
    now: u64,
    older_than_days: u32,
) -> PrunePlan {
    let cutoff = now.saturating_sub(u64::from(older_than_days) * SECONDS_PER_DAY);
    let all_dirs: Vec<&Path> = every_copy.iter().filter_map(|s| s.path.parent()).collect();

    let mut plan = PrunePlan::default();
    for skill in skills {
        let last_use = last_uses.of(skill);
        if !last_use.is_stale(cutoff) {
            continue;
        }
        let path = skill
            .path
            .parent()
            .map_or_else(|| skill.path.clone(), Path::to_path_buf);
        let name = skill_dir_name(skill);
        let refusal = removal_refusal(skill, &all_dirs)
            .or_else(|| (!records_usage(skill)).then_some(UNRECORDED_REASON));
        match refusal {
            Some(reason) => plan.skipped.push(Skipped { name, path, reason }),
            None => plan.candidates.push(Candidate {
                name,
                path,
                root: skill.root.clone(),
                last_used: match last_use {
                    LastUse::At(time) => rfc3339(time),
                    LastUse::Never | LastUse::Undated => None,
                },
                may_be_used_by: Vec::new(),
            }),
        }
    }
    plan.candidates.sort_by(|a, b| a.path.cmp(&b.path));
    plan.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    plan
}

fn print_suggestions(
    plan: &PrunePlan,
    history: &History,
    now: u64,
    older_than_days: u32,
    format: OutputFormat,
) -> Result<()> {
    if format.is_json() {
        let report = SuggestReport {
            older_than_days,
            history_start: history
                .starts
                .iter()
                .map(|&(_, start)| start)
                .min()
                .and_then(rfc3339),
            history_starts: history
                .starts
                .iter()
                .filter_map(|&(cli, start)| {
                    Some((cli.map_or("unknown", Harness::as_str), rfc3339(start)?))
                })
                .collect(),
            no_history: history.missing.iter().map(|cli| cli.as_str()).collect(),
            unread: history.unread.clone(),
            candidates: &plan.candidates,
            skipped: &plan.skipped,
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    print!("{}", render_text(plan, history, now, older_than_days));
    Ok(())
}

fn render_text(plan: &PrunePlan, history: &History, now: u64, days: u32) -> String {
    let mut text = String::new();
    if plan.candidates.is_empty() {
        text.push_str(&format!("No skills unused for more than {days} days.\n"));
    } else {
        text.push_str(&format!(
            "{} skill(s) unused for more than {days} days:\n",
            plan.candidates.len()
        ));
        text.push_str(&render_candidates(&plan.candidates));
    }
    if !plan.skipped.is_empty() {
        text.push_str("\nStale but protected, so never deleted:\n");
        for skipped in &plan.skipped {
            text.push_str(&format!(
                "  {:30} {} ({})\n",
                skipped.name,
                skipped.path.display(),
                skipped.reason
            ));
        }
    }
    if let Some(caveat) = history_caveat(history, now, days) {
        text.push_str(&format!("\nNote: {caveat}\n"));
    }
    text
}

fn render_candidates(candidates: &[Candidate]) -> String {
    let mut text: String = candidates
        .iter()
        .map(|candidate| {
            let used = match &candidate.last_used {
                Some(time) => format!("last used {}", &time[..10.min(time.len())]),
                None => "never used in mined sessions".to_string(),
            };
            let others = if candidate.may_be_used_by.is_empty() {
                String::new()
            } else {
                format!(" (also loaded by {})", candidate.may_be_used_by.join(", "))
            };
            format!(
                "  {:30} {:34} {}{others}\n",
                candidate.name,
                used,
                candidate.path.display()
            )
        })
        .collect();
    if candidates.iter().any(|c| !c.may_be_used_by.is_empty()) {
        text.push_str(
            "Note: Cursor and Copilot record no skill use, so a skill they also load may be in \
             use there.\n",
        );
    }
    text
}

/// Deletes `plan.candidates` inside a snapshot session under
/// `snapshot_root`, after confirmation unless `yes`, and names the snapshot.
/// No candidates means no snapshot and no prompt. `caveat`, when the history
/// has gaps, is shown before the prompt.
fn apply_plan(
    plan: &PrunePlan,
    yes: bool,
    caveat: Option<&str>,
    snapshot_root: &Path,
) -> Result<()> {
    if plan.candidates.is_empty() {
        println!("Nothing to prune.");
        return Ok(());
    }
    print!("{}", render_candidates(&plan.candidates));
    if let Some(caveat) = caveat {
        eprintln!("Warning: {caveat}");
    }
    if !yes {
        let confirmed = inquire::Confirm::new(&format!(
            "Delete these {} skill(s)? A snapshot is taken first.",
            plan.candidates.len()
        ))
        .with_default(false)
        .prompt()?;
        if !confirmed {
            println!("Cancelled; nothing deleted.");
            return Ok(());
        }
    }

    let earlier = snapshot_names(snapshot_root);
    let _session = skrills_sync::snapshot::begin(snapshot_root)
        .context("Could not take a snapshot; nothing deleted")?;
    let snapshot = snapshot_names(snapshot_root)
        .into_iter()
        .find(|name| !earlier.contains(name))
        .map_or_else(String::new, |name| format!(" into snapshot {name}"));

    let mut removed = 0_usize;
    for candidate in &plan.candidates {
        if let Some(reason) = dir_refusal(&candidate.path, &candidate.root) {
            bail!(
                "{} is no longer safe to delete ({reason}); removed {removed} of {}. \
                 Undo with `skrills sync-rollback`",
                candidate.path.display(),
                plan.candidates.len()
            );
        }
        skrills_sync::snapshot::remove_recorded_tree(&candidate.path).with_context(|| {
            format!(
                "Failed to remove {}; removed {removed} of {}. Undo with `skrills sync-rollback`",
                candidate.path.display(),
                plan.candidates.len()
            )
        })?;
        removed += 1;
    }
    println!("Removed {removed} skill(s){snapshot}. Undo with `skrills sync-rollback`.");
    Ok(())
}

/// Names of the snapshots under `root`; an unreadable root lists none, which
/// only costs the name in the closing line.
fn snapshot_names(root: &Path) -> Vec<String> {
    skrills_sync::snapshot::list(root)
        .map(|found| found.into_iter().map(|snapshot| snapshot.name).collect())
        .unwrap_or_else(|e| {
            tracing::warn!(root = %root.display(), error = %e, "Could not list snapshots");
            Vec::new()
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrills_discovery::SkillSource;

    /// 2027-01-15 UTC.
    const NOW: u64 = 1_800_000_000;

    fn skill_in(root: &Path, dir_name: &str, source: SkillSource, fm: Option<&str>) -> SkillMeta {
        let dir = root.join(dir_name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), "# skill\n").unwrap();
        SkillMeta {
            name: format!("{dir_name}/SKILL.md"),
            path: dir.join("SKILL.md"),
            source,
            root: root.to_path_buf(),
            hash: String::new(),
            description: None,
            frontmatter_name: fm.map(str::to_string),
        }
    }

    fn used(entries: &[(&str, u64)]) -> LastUses {
        let mut uses = LastUses::default();
        for (name, time) in entries {
            uses.record(name, Some(*time).filter(|&time| time > 0));
        }
        uses
    }

    /// [`super::plan`] over a 90-day window for skills with no other copies.
    fn plan(skills: &[SkillMeta], uses: &LastUses) -> PrunePlan {
        super::plan(skills, skills, uses, NOW, 90)
    }

    fn names(plan: &PrunePlan) -> Vec<&str> {
        plan.candidates.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn a_skill_used_exactly_the_threshold_ago_is_fresh_and_one_second_older_is_stale() {
        let root = tempfile::tempdir().unwrap();
        let skills = [
            skill_in(root.path(), "at-limit", SkillSource::Extra(0), None),
            skill_in(root.path(), "past-limit", SkillSource::Extra(0), None),
        ];
        let uses = used(&[
            ("at-limit", NOW - 90 * SECONDS_PER_DAY),
            ("past-limit", NOW - 90 * SECONDS_PER_DAY - 1),
        ]);

        let plan = plan(&skills, &uses);

        assert_eq!(names(&plan), ["past-limit"]);
    }

    #[test]
    fn a_skill_with_no_recorded_use_is_a_candidate_without_a_date() {
        let root = tempfile::tempdir().unwrap();
        let skills = [skill_in(root.path(), "unused", SkillSource::Extra(0), None)];

        let plan = plan(&skills, &used(&[("other", NOW)]));

        assert_eq!(names(&plan), ["unused"]);
        assert_eq!(plan.candidates[0].last_used, None);
        assert!(render_candidates(&plan.candidates).contains("never used in mined sessions"));
    }

    #[test]
    fn a_stale_candidate_reports_the_date_of_its_last_use() {
        let root = tempfile::tempdir().unwrap();
        let skills = [skill_in(root.path(), "old", SkillSource::Extra(0), None)];
        // 2023-11-14T22:13:20Z
        let uses = used(&[("old", 1_700_000_000)]);

        let plan = plan(&skills, &uses);

        assert!(plan.candidates[0]
            .last_used
            .as_deref()
            .unwrap()
            .starts_with("2023-11-14"));
        assert!(render_candidates(&plan.candidates).contains("last used 2023-11-14"));
    }

    /// Cursor and Copilot use leaves no record, so the report says who else
    /// loads a skill before it is deleted.
    #[test]
    fn a_shared_candidate_names_the_installed_clis_that_also_load_it() {
        let home = tempfile::tempdir().unwrap();
        let skills = [
            skill_in(
                &home.path().join(".agents/skills"),
                "shared",
                SkillSource::Agent,
                None,
            ),
            skill_in(
                &home.path().join(".claude/skills"),
                "claude",
                SkillSource::Claude,
                None,
            ),
            skill_in(
                &home.path().join("mine"),
                "own",
                SkillSource::Extra(0),
                None,
            ),
        ];
        let users = || {
            let mut plan = plan(&skills, &used(&[("other", NOW)]));
            for candidate in &mut plan.candidates {
                candidate.may_be_used_by = may_be_used_by(&candidate.path, home.path());
            }
            let users: Vec<_> = plan
                .candidates
                .iter()
                .map(|c| (c.name.clone(), c.may_be_used_by.join("+")))
                .collect();
            (users, render_candidates(&plan.candidates))
        };
        let named = |pairs: [(&str, &str); 3]| pairs.map(|(a, b)| (a.to_string(), b.to_string()));

        let (none, text) = users();
        assert_eq!(none, named([("shared", ""), ("claude", ""), ("own", "")]));
        assert!(!text.contains("Note:"), "{text}");

        std::fs::create_dir(home.path().join(".cursor")).unwrap();
        std::fs::create_dir(home.path().join(".copilot")).unwrap();
        let (both, text) = users();
        assert_eq!(
            both,
            named([
                ("shared", "Cursor+Copilot"),
                ("claude", "Cursor"),
                ("own", "")
            ])
        );
        assert!(text.contains("(also loaded by Cursor, Copilot)"), "{text}");
        assert!(text.contains("Note:"), "{text}");
    }

    #[test]
    fn a_load_the_uses_missed_keeps_the_skill() {
        let root = tempfile::tempdir().unwrap();
        let skills = [skill_in(root.path(), "slash", SkillSource::Extra(0), None)];
        let mut uses = used(&[("slash", 1_700_000_000)]);
        assert_eq!(names(&plan(&skills, &uses)), ["slash"]);

        let load = |loaded_at| SkillLoad {
            event_key: "k".into(),
            harness: Harness::Claude,
            session_id: "s".into(),
            skill: "plugin:slash".into(),
            loaded_at,
        };
        record_loads(&mut uses, &[load(Some(NOW))]);
        assert!(plan(&skills, &uses).candidates.is_empty());

        let mut undated = used(&[("slash", 1_700_000_000)]);
        record_loads(&mut undated, &[load(None), load(Some(1))]);
        assert!(plan(&skills, &undated).candidates.is_empty());
    }

    #[test]
    fn a_use_with_an_unknown_time_keeps_the_skill_out_of_the_candidates() {
        let root = tempfile::tempdir().unwrap();
        let skills = [skill_in(
            root.path(),
            "undated",
            SkillSource::Extra(0),
            None,
        )];

        let plan = plan(&skills, &used(&[("undated", 0)]));

        assert!(plan.candidates.is_empty());
    }

    #[test]
    fn an_undated_use_under_either_name_keeps_the_skill_out_of_the_candidates() {
        let root = tempfile::tempdir().unwrap();
        let skills = [skill_in(
            root.path(),
            "dir-name",
            SkillSource::Extra(0),
            Some("front-name"),
        )];
        let uses = used(&[("dir-name", 1_700_000_000), ("front-name", 0)]);

        let plan = plan(&skills, &uses);

        assert!(plan.candidates.is_empty(), "{plan:?}");
    }

    #[test]
    fn a_skill_under_a_plugin_cache_or_mirror_path_is_refused_whatever_its_root_label() {
        let root = tempfile::tempdir().unwrap();
        let skills = [
            skill_in(
                &root.path().join("plugins/cache/v/p/skills"),
                "cached",
                SkillSource::Claude,
                None,
            ),
            skill_in(
                &root.path().join("plugins/marketplaces/v/skills"),
                "market",
                SkillSource::Extra(0),
                None,
            ),
            skill_in(
                &root.path().join("skills-mirror"),
                "mirrored",
                SkillSource::Codex,
                None,
            ),
        ];
        let skills = skills.map(|skill| SkillMeta {
            root: root.path().to_path_buf(),
            ..skill
        });

        let plan = plan(&skills, &used(&[("other", NOW)]));

        assert!(plan.candidates.is_empty(), "{plan:?}");
        assert_eq!(plan.skipped.len(), 3, "{plan:?}");
    }

    /// A root that is a symlink to a plugin cache (or `--skill-dir .` run
    /// from inside one) hides `plugins/cache` from the path as given.
    #[cfg(unix)]
    #[test]
    fn a_plugin_cache_skill_reached_through_a_symlinked_root_is_refused() {
        let real = tempfile::tempdir().unwrap();
        let linked = tempfile::tempdir().unwrap();
        let cache_skills = real.path().join("plugins/cache/acme/p/skills");
        skill_in(&cache_skills, "cached", SkillSource::Extra(0), None);
        let root = linked.path().join("root");
        std::os::unix::fs::symlink(&cache_skills, &root).unwrap();
        let skill = SkillMeta {
            name: "cached/SKILL.md".into(),
            path: root.join("cached/SKILL.md"),
            source: SkillSource::Extra(0),
            root: root.clone(),
            hash: String::new(),
            description: None,
            frontmatter_name: None,
        };

        let plan = plan(&[skill], &used(&[("other", NOW)]));

        assert!(plan.candidates.is_empty(), "{plan:?}");
        assert_eq!(
            plan.skipped[0].reason,
            skrills_discovery::cleanup::PLUGIN_REASON
        );
    }

    /// The second candidate vanished between the plan and the delete: the
    /// error says how far the run got, and the first deletion is in the
    /// snapshot.
    #[test]
    fn a_candidate_refused_at_delete_time_reports_how_many_were_removed() {
        let root = tempfile::tempdir().unwrap();
        let snapshots = tempfile::tempdir().unwrap();
        let first = skill_in(root.path(), "a-first", SkillSource::Extra(0), None);
        let candidate = |name: &str| Candidate {
            name: name.to_string(),
            path: root.path().join(name),
            root: root.path().to_path_buf(),
            last_used: None,
            may_be_used_by: Vec::new(),
        };
        let plan = PrunePlan {
            candidates: vec![candidate("a-first"), candidate("b-gone")],
            skipped: Vec::new(),
        };

        let err = apply_plan(&plan, true, None, snapshots.path())
            .unwrap_err()
            .to_string();

        assert!(err.contains("removed 1 of 2"), "{err}");
        assert!(err.contains("b-gone"), "{err}");
        assert!(!first.path.exists());
        let taken = skrills_sync::snapshot::list(snapshots.path()).unwrap();
        assert_eq!(taken.len(), 1);
        assert!(taken[0].entries > 0);
    }

    #[test]
    fn use_recorded_under_the_frontmatter_name_or_another_case_counts() {
        let root = tempfile::tempdir().unwrap();
        let skills = [
            skill_in(
                root.path(),
                "dir-a",
                SkillSource::Extra(0),
                Some("Friendly-Name"),
            ),
            skill_in(root.path(), "Dir-B", SkillSource::Extra(0), None),
        ];
        let uses = used(&[("friendly-name", NOW), ("dir-b", NOW)]);

        let plan = plan(&skills, &uses);

        assert!(plan.candidates.is_empty(), "{plan:?}");
    }

    #[test]
    fn plugin_cache_marketplace_and_mirror_skills_are_skipped_with_a_reason() {
        let root = tempfile::tempdir().unwrap();
        let skills = [
            skill_in(root.path(), "cached", SkillSource::Cache, None),
            skill_in(root.path(), "market", SkillSource::Marketplace, None),
            skill_in(root.path(), "mirrored", SkillSource::Mirror, None),
        ];

        let plan = plan(&skills, &used(&[("other", NOW)]));

        assert!(plan.candidates.is_empty());
        assert_eq!(plan.skipped.len(), 3);
        assert!(plan.skipped.iter().any(|s| s.reason.contains("plugin")));
        assert!(plan.skipped.iter().any(|s| s.reason.contains("mirror")));
        assert!(render_text(&plan, &History::default(), NOW, 90).contains("Stale but protected"));
    }

    #[test]
    fn a_skill_directory_that_is_the_root_itself_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("SKILL.md"), "# skill\n").unwrap();
        let skills = [SkillMeta {
            name: "SKILL.md".into(),
            path: root.path().join("SKILL.md"),
            source: SkillSource::Extra(0),
            root: root.path().to_path_buf(),
            hash: String::new(),
            description: None,
            frontmatter_name: None,
        }];

        let plan = plan(&skills, &used(&[("other", NOW)]));

        assert!(plan.candidates.is_empty());
        assert_eq!(plan.skipped.len(), 1);
    }

    #[test]
    fn a_file_that_is_not_skill_md_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        let mut skill = skill_in(root.path(), "flat", SkillSource::Extra(0), None);
        std::fs::write(root.path().join("flat/notes.md"), "x").unwrap();
        skill.path = root.path().join("flat/notes.md");

        let plan = plan(&[skill], &used(&[("other", NOW)]));

        assert!(plan.candidates.is_empty());
        assert_eq!(plan.skipped.len(), 1);
    }

    #[test]
    fn a_skill_that_contains_another_skill_is_skipped_so_the_inner_one_survives() {
        let root = tempfile::tempdir().unwrap();
        let outer = skill_in(root.path(), "outer", SkillSource::Extra(0), None);
        let inner = skill_in(
            &root.path().join("outer"),
            "inner",
            SkillSource::Extra(0),
            None,
        );
        let uses = used(&[("inner", NOW)]);

        let plan = plan(&[outer, inner], &uses);

        assert!(plan.candidates.is_empty(), "{plan:?}");
        assert!(plan.skipped[0].reason.contains("contains another skill"));
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_skill_directory_is_skipped() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        let target = skill_in(elsewhere.path(), "linked", SkillSource::Extra(0), None);
        std::os::unix::fs::symlink(target.path.parent().unwrap(), root.path().join("linked"))
            .unwrap();
        let linked = SkillMeta {
            path: root.path().join("linked/SKILL.md"),
            root: root.path().to_path_buf(),
            ..target
        };

        let plan = plan(&[linked], &used(&[("other", NOW)]));

        assert!(plan.candidates.is_empty());
        assert!(plan.skipped[0].reason.contains("symlink"));
    }

    #[cfg(unix)]
    #[test]
    fn a_real_directory_reached_through_a_symlinked_parent_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let elsewhere = tempfile::tempdir().unwrap();
        skill_in(
            &elsewhere.path().join("group"),
            "inner",
            SkillSource::Extra(0),
            None,
        );
        std::os::unix::fs::symlink(elsewhere.path().join("group"), root.path().join("group"))
            .unwrap();

        let reason = dir_refusal(&root.path().join("group/inner"), root.path());

        assert!(reason.unwrap().contains("outside its skill root"));
    }

    #[test]
    fn a_missing_directory_is_refused_at_delete_time() {
        let root = tempfile::tempdir().unwrap();

        let reason = dir_refusal(&root.path().join("gone"), root.path());

        assert!(reason.unwrap().contains("cannot be inspected"));
    }

    #[test]
    fn history_shorter_than_the_threshold_adds_a_caveat() {
        let plan = PrunePlan::default();

        let starts = |days| History {
            starts: vec![
                (Some(Harness::Claude), NOW - days * SECONDS_PER_DAY),
                (Some(Harness::Codex), NOW - 400 * SECONDS_PER_DAY),
            ],
            ..History::default()
        };
        let short = render_text(&plan, &starts(10), NOW, 90);
        let long = render_text(&plan, &starts(400), NOW, 90);

        assert!(short.contains("Claude Code history only starts"), "{short}");
        assert!(!short.contains("Codex"), "{short}");
        assert!(!long.contains("only starts"), "{long}");
        assert!(long.contains("No skills unused for more than 90 days"));
    }
}
