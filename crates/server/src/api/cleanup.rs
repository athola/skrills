//! `GET /api/cleanup`: installed skills worth reviewing for removal.
//!
//! It only suggests. Deleting stays with `skrills prune`, run on the machine,
//! which snapshots first.

use super::{skills::ApiState, ScanStatus};
use axum::{extract::State, http::StatusCode, routing::get, Json, Router};
use parking_lot::Mutex;
use serde::Serialize;
use skrills_discovery::cleanup::{
    installed_plugins, may_be_used_by, suggest_cleanup_with, CleanupItem, CleanupReason, LastUse,
    LastUses, DEFAULT_UNUSED_DAYS,
};
use skrills_discovery::{discover_every_copy, skill_roots_or_default, RootSettings, SkillMeta};
use skrills_intelligence::{installed_skill_identity, CliDirs};
use skrills_metrics::{LoadScanStatus, MetricsCollector};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const SECONDS_PER_DAY: u64 = 86_400;
/// Skills listed per reason; `total` counts them all.
const MAX_ITEMS: usize = 100;
/// A report is kept this long at most: building one reads every skill file.
const REPORT_TTL: Duration = Duration::from_secs(60);

/// Skills to list and the loads that show which are in use.
pub struct CleanupState {
    /// Installed skills.
    pub skills: Arc<ApiState>,
    /// Recorded loads.
    pub metrics: Arc<MetricsCollector>,
    /// The last report, shared by every open page.
    cached: Mutex<Option<CachedReport>>,
}

struct CachedReport {
    built: Instant,
    /// A later import can change what is unused.
    scan: LoadScanStatus,
    report: Arc<CleanupReport>,
}

impl CleanupState {
    /// Suggestions for `skills`, judged by the loads in `metrics`.
    pub fn new(skills: Arc<ApiState>, metrics: Arc<MetricsCollector>) -> Self {
        Self {
            skills,
            metrics,
            cached: Mutex::new(None),
        }
    }

    /// The last report if it still holds, else a new one. The lock is held
    /// meanwhile, so pages that ask together build one between them.
    fn report(&self, now: u64) -> anyhow::Result<Arc<CleanupReport>> {
        let scan = self.metrics.load_scan_status()?;
        let mut cached = self.cached.lock();
        if let Some(last) = cached.as_ref() {
            if last.scan == scan && last.built.elapsed() < REPORT_TTL {
                return Ok(Arc::clone(&last.report));
            }
        }
        // Not the `/api/skills` list, which keeps one copy of a skill: old
        // versions and copies are what is being looked for.
        let roots = skill_roots_or_default(&self.skills.skill_dirs, &RootSettings::from_env()?);
        let skills = discover_every_copy(&roots)?;
        let report = report(
            &skills,
            &self.metrics,
            &super::cli_dirs(),
            scan.clone(),
            now,
        )?;
        let report = Arc::new(report);
        *cached = Some(CachedReport {
            built: Instant::now(),
            scan,
            report: Arc::clone(&report),
        });
        Ok(report)
    }
}

#[derive(Debug, Serialize)]
struct CleanupReport {
    /// Installed skills looked at.
    installed: usize,
    /// Skills suggested, each counted once.
    suggested: usize,
    unused_days: u32,
    /// Harnesses whose history starts inside the window, with the RFC 3339
    /// time it starts: older use of their skills would not show.
    short_history: BTreeMap<String, String>,
    /// Until `complete`, skills are not judged by their use.
    scan: ScanStatus,
    groups: Vec<CleanupGroup>,
}

#[derive(Debug, Serialize)]
struct CleanupGroup {
    reason: CleanupReason,
    total: usize,
    items: Vec<CleanupEntry>,
}

#[derive(Debug, Serialize)]
struct CleanupEntry {
    name: String,
    /// The skill file, or for an old plugin version its directory.
    path: String,
    /// Skills the entry stands for.
    skills: usize,
    /// RFC 3339 time of the last recorded load. Null when none is recorded, or
    /// one at an unknown time. Missing for an old plugin version, whose skills
    /// each have their own.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_used: Option<Option<String>>,
    /// Installed CLIs that also load the skill but record no use of it.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    may_be_used_by: Vec<&'static str>,
    /// The plugin's newer version directory, or the skill file this one copies.
    kept: Option<String>,
}

fn report(
    skills: &[SkillMeta],
    metrics: &MetricsCollector,
    dirs: &CliDirs,
    scan: LoadScanStatus,
    now: u64,
) -> anyhow::Result<CleanupReport> {
    let cutoff = now.saturating_sub(u64::from(DEFAULT_UNUSED_DAYS) * SECONDS_PER_DAY);
    let scan = ScanStatus::from(scan);
    let mut uses = LastUses::default();
    for (name, time) in metrics.last_skill_loads()? {
        uses.record(&name, time);
    }
    let mut short_history = metrics.load_history_starts()?;
    short_history.retain(|_, start| *start > cutoff);

    let mut suggestions =
        suggest_cleanup_with(skills, &uses, cutoff, &installed_plugins(&dirs.claude)?);
    if !scan.complete {
        // The loads that would keep a skill may not be read yet.
        suggestions
            .retain(|item| matches!(item.reason, CleanupReason::OldVersion | CleanupReason::Copy));
    }
    let suggested = suggestions.len();
    let mut groups: Vec<CleanupGroup> = Vec::new();
    // Suggestions come sorted by reason.
    for item in suggestions {
        if groups
            .last()
            .is_none_or(|group| group.reason != item.reason)
        {
            groups.push(CleanupGroup {
                reason: item.reason,
                total: 0,
                items: Vec::new(),
            });
        }
        let Some(group) = groups.last_mut() else {
            continue;
        };
        group.total += 1;
        // An old version goes as a whole, so it is one entry. Its skills come
        // together, because suggestions of one reason are sorted by path.
        let old = (item.reason == CleanupReason::OldVersion)
            .then(|| old_version_dir(&item))
            .flatten();
        let path = super::strip_home_prefix(old.as_deref().unwrap_or(&item.skill.path));
        if let Some(entry) = group.items.last_mut().filter(|entry| entry.path == path) {
            entry.skills += 1;
        } else if group.items.len() < MAX_ITEMS {
            group.items.push(CleanupEntry {
                name: old.as_deref().map_or_else(
                    || installed_skill_identity(&item.skill.path.to_string_lossy(), dirs),
                    plugin_and_version,
                ),
                path,
                skills: 1,
                last_used: old.is_none().then(|| match item.last_use {
                    LastUse::At(time) => super::rfc3339(time),
                    LastUse::Never | LastUse::Undated => None,
                }),
                may_be_used_by: item
                    .skill
                    .path
                    .parent()
                    .map(|dir| may_be_used_by(dir, &dirs.home))
                    .unwrap_or_default(),
                kept: item.kept.map(|kept| super::strip_home_prefix(&kept)),
            });
        }
    }
    Ok(CleanupReport {
        installed: skills.len(),
        suggested,
        unused_days: DEFAULT_UNUSED_DAYS,
        short_history: short_history
            .into_iter()
            .filter_map(|(harness, start)| Some((harness, super::rfc3339(start)?)))
            .collect(),
        scan,
        groups,
    })
}

/// The version directory `item` is in, beside the newer one.
fn old_version_dir(item: &CleanupItem<'_>) -> Option<PathBuf> {
    let plugin = item.kept.as_ref()?.parent()?;
    let version = item.skill.path.strip_prefix(plugin).ok()?.iter().next()?;
    Some(plugin.join(version))
}

/// `plugin 1.2.3` for `.../plugin/1.2.3`.
fn plugin_and_version(dir: &Path) -> String {
    let parts: Vec<_> = dir
        .iter()
        .rev()
        .take(2)
        .map(|p| p.to_string_lossy())
        .collect();
    parts.into_iter().rev().collect::<Vec<_>>().join(" ")
}

async fn get_cleanup(
    State(state): State<Arc<CleanupState>>,
) -> Result<Json<Arc<CleanupReport>>, StatusCode> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    tokio::task::spawn_blocking(move || state.report(now))
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "Cleanup task panicked");
            StatusCode::INTERNAL_SERVER_ERROR
        })?
        .map(Json)
        .map_err(|e| {
            tracing::warn!(error = %e, "Could not build the cleanup report");
            StatusCode::INTERNAL_SERVER_ERROR
        })
}

/// Create the cleanup API route.
pub fn cleanup_routes(state: Arc<CleanupState>) -> Router {
    Router::new()
        .route("/api/cleanup", get(get_cleanup))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrills_discovery::SkillSource;
    use skrills_metrics::NewSkillLoad;

    /// Skills on disk: one that cannot be looked at is not suggested.
    fn skill(root: &Path, path: &str) -> SkillMeta {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let body = path.display().to_string();
        std::fs::write(&path, &body).unwrap();
        SkillMeta {
            name: body.clone(),
            path,
            source: SkillSource::Extra(0),
            root: root.to_path_buf(),
            hash: body.clone(),
            description: Some(body),
            frontmatter_name: None,
        }
    }

    fn complete() -> LoadScanStatus {
        LoadScanStatus {
            first_completed_at: Some(1),
            last_scan_at: Some(1),
            last_error: None,
        }
    }

    fn report_at(
        root: &Path,
        skills: &[SkillMeta],
        metrics: &MetricsCollector,
        scan: LoadScanStatus,
        now: u64,
    ) -> CleanupReport {
        report(skills, metrics, &CliDirs::new(root, None, None), scan, now).unwrap()
    }

    #[test]
    fn an_old_plugin_version_is_one_entry_for_all_its_skills() {
        let root = tempfile::tempdir().unwrap();
        let skills = ["1.0.0/skills/a", "1.0.0/skills/b", "2.0.0/skills/a"]
            .map(|at| skill(root.path(), &format!("plugins/cache/m/p/{at}/SKILL.md")));
        let metrics = MetricsCollector::in_memory().unwrap();
        let now = 400 * SECONDS_PER_DAY;
        let report = report_at(root.path(), &skills, &metrics, complete(), now);

        assert_eq!((report.groups.len(), report.groups[0].total), (1, 2));
        let [entry] = &report.groups[0].items[..] else {
            panic!("{report:?}");
        };
        assert_eq!((entry.name.as_str(), entry.skills), ("p 1.0.0", 2));
        let plugin = root.path().join("plugins/cache/m/p");
        assert_eq!(Path::new(&entry.path), plugin.join("1.0.0"));
        assert_eq!(
            entry.kept.as_deref().map(Path::new),
            Some(&*plugin.join("2.0.0"))
        );
        let json = serde_json::to_value(entry).unwrap();
        assert!(json.get("last_used").is_none(), "one skill's use: {json}");
    }

    #[test]
    fn report_counts_every_suggestion_caps_the_list_and_names_short_history() {
        let now = 400 * SECONDS_PER_DAY;
        let metrics = MetricsCollector::in_memory().unwrap();
        let load = |event_key, harness, skill_name, at| NewSkillLoad {
            event_key,
            harness,
            session_id: "s",
            skill_name,
            loaded_at: Some(at),
        };
        metrics
            .record_skill_loads(&[
                load("a", "codex", "p:s000", SECONDS_PER_DAY),
                load("b", "claude", "s001", now - 5),
            ])
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let skills: Vec<SkillMeta> = (0..150)
            .map(|n| skill(root.path(), &format!("s{n:03}/SKILL.md")))
            .collect();

        let report = report_at(root.path(), &skills, &metrics, complete(), now);

        // All but s001, which was used five seconds ago.
        assert_eq!((report.installed, report.suggested), (150, 149));
        assert_eq!(report.groups.len(), 1);
        let unused = &report.groups[0];
        assert_eq!(unused.reason, CleanupReason::Unused);
        assert_eq!((unused.total, unused.items.len()), (149, MAX_ITEMS));
        let last_used = |at: usize| unused.items[at].last_used.clone().unwrap();
        assert_eq!(last_used(0).as_deref(), Some("1970-01-02T00:00:00Z"));
        assert_eq!(last_used(1), None);
        assert_eq!(
            report.short_history.keys().collect::<Vec<_>>(),
            ["claude"],
            "Codex history covers the window"
        );
    }

    /// The first import goes from the oldest transcript to the newest, so a
    /// skill used this week has no load yet.
    #[test]
    fn no_skill_is_called_unused_before_the_first_import_is_done() {
        let root = tempfile::tempdir().unwrap();
        let skills = [skill(root.path(), "a/SKILL.md")];
        let metrics = MetricsCollector::in_memory().unwrap();
        metrics
            .record_skill_loads(&[NewSkillLoad {
                event_key: "k",
                harness: "claude",
                session_id: "s",
                skill_name: "other",
                loaded_at: Some(1),
            }])
            .unwrap();
        let now = 400 * SECONDS_PER_DAY;
        let suggested = |scan| report_at(root.path(), &skills, &metrics, scan, now).suggested;

        assert_eq!(suggested(LoadScanStatus::default()), 0);
        assert_eq!(suggested(complete()), 1);
    }

    #[test]
    fn a_report_is_shared_until_the_next_import() {
        let _env = crate::test_support::env_guard();
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::set_env_var("HOME", home.path().to_str());
        let metrics = Arc::new(MetricsCollector::in_memory().unwrap());
        let skills = home.path().join("skills");
        std::fs::create_dir(&skills).unwrap();
        let state = CleanupState::new(Arc::new(ApiState::new(vec![skills])), metrics.clone());

        let first = state.report(1).unwrap();
        assert!(Arc::ptr_eq(&first, &state.report(1).unwrap()));
        metrics.record_load_scan(9, Ok(())).unwrap();
        assert!(!Arc::ptr_eq(&first, &state.report(1).unwrap()));
    }

    /// From files on disk: `/api/skills` keeps one of the two versions, and
    /// cleanup has to see both.
    #[test]
    fn the_route_reports_an_old_plugin_version_it_finds_on_disk() {
        let _env = crate::test_support::env_guard();
        let home = tempfile::tempdir().unwrap();
        let _home = crate::test_support::set_env_var("HOME", home.path().to_str());
        let cache = home.path().join("plugins/cache");
        for version in ["1.0.0", "2.0.0"] {
            let dir = cache.join("m/p").join(version).join("skills/a");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("SKILL.md"),
                "---\nname: a\ndescription: Does it\n---\n",
            )
            .unwrap();
        }
        let state = Arc::new(CleanupState::new(
            Arc::new(ApiState::new(vec![cache])),
            Arc::new(MetricsCollector::in_memory().unwrap()),
        ));

        // A runtime of its own, so the env guard is not held across an await.
        let Json(report) = tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(get_cleanup(State(state)))
            .unwrap();

        assert_eq!(report.installed, 2);
        let [group] = &report.groups[..] else {
            panic!("{report:?}");
        };
        assert_eq!(group.reason, CleanupReason::OldVersion, "{report:?}");
        assert_eq!(group.items[0].name, "p 1.0.0");
    }
}
