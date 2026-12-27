//! `GET /api/cleanup`: installed skills worth reviewing for removal.
//!
//! It only suggests. Deleting stays with `skrills prune`, run on the machine,
//! which snapshots first.

use super::skills::ApiState;
use axum::{extract::State, http::StatusCode, routing::get, Json, Router};
use serde::Serialize;
use skrills_discovery::cleanup::{suggest_cleanup, CleanupItem, CleanupReason, LastUse, LastUses};
use skrills_discovery::{discover_every_copy, skill_roots_or_default, RootSettings, SkillMeta};
use skrills_metrics::MetricsCollector;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// A skill is unused after this many days, as `skrills prune` has it.
const UNUSED_DAYS: u64 = 90;
const SECONDS_PER_DAY: u64 = 86_400;
/// Skills listed per reason; `total` counts them all.
const MAX_ITEMS: usize = 100;

/// Skills to list and the loads that show which are in use.
pub struct CleanupState {
    /// Installed skills.
    pub skills: Arc<ApiState>,
    /// Recorded loads.
    pub metrics: Arc<MetricsCollector>,
}

#[derive(Debug, Serialize)]
struct CleanupReport {
    /// Installed skills looked at.
    installed: usize,
    /// Skills suggested, each counted once.
    suggested: usize,
    unused_days: u64,
    /// Harnesses whose history starts inside the window, with the Unix time it
    /// starts: older use of their skills would not show.
    short_history: BTreeMap<String, u64>,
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
    /// Unix time of the last recorded load.
    last_used: Option<u64>,
    /// The plugin's newer version directory, or the skill file this one copies.
    kept: Option<String>,
}

fn report(
    skills: &[SkillMeta],
    metrics: &MetricsCollector,
    now: u64,
) -> skrills_metrics::Result<CleanupReport> {
    let cutoff = now.saturating_sub(UNUSED_DAYS * SECONDS_PER_DAY);
    let mut uses = LastUses::default();
    for (name, time) in metrics.last_skill_loads()? {
        uses.record(&name, time);
    }
    let mut short_history = metrics.load_history_starts()?;
    short_history.retain(|_, start| *start > cutoff);

    let suggestions = suggest_cleanup(skills, &uses, cutoff);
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
                    || skrills_intelligence::skill_identity(&item.skill.path.to_string_lossy()),
                    plugin_and_version,
                ),
                path,
                skills: 1,
                last_used: match item.last_use {
                    LastUse::At(time) => Some(time),
                    LastUse::Never | LastUse::Undated => None,
                },
                kept: item.kept.map(|kept| super::strip_home_prefix(&kept)),
            });
        }
    }
    Ok(CleanupReport {
        installed: skills.len(),
        suggested,
        unused_days: UNUSED_DAYS,
        short_history,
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
) -> Result<Json<CleanupReport>, StatusCode> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    let metrics = Arc::clone(&state.metrics);
    tokio::task::spawn_blocking(move || {
        // Not the `/api/skills` list, which keeps one copy of a skill: old
        // versions and copies are what is being looked for.
        let roots = skill_roots_or_default(&state.skills.skill_dirs, &RootSettings::from_env()?);
        let skills = discover_every_copy(&roots)?;
        anyhow::Ok(report(&skills, &metrics, now)?)
    })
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

    fn skill(path: &str, description: &str) -> SkillMeta {
        SkillMeta {
            name: path.to_string(),
            path: path.into(),
            source: SkillSource::Extra(0),
            root: "/r".into(),
            hash: path.to_string(),
            description: Some(description.to_string()),
            frontmatter_name: None,
        }
    }

    #[test]
    fn an_old_plugin_version_is_one_entry_for_all_its_skills() {
        let skills = [
            skill("/r/plugins/cache/m/p/1.0.0/skills/a/SKILL.md", "a1"),
            skill("/r/plugins/cache/m/p/1.0.0/skills/b/SKILL.md", "b1"),
            skill("/r/plugins/cache/m/p/2.0.0/skills/a/SKILL.md", "a2"),
        ];
        let metrics = MetricsCollector::in_memory().unwrap();
        let report = report(&skills, &metrics, 400 * SECONDS_PER_DAY).unwrap();

        assert_eq!((report.groups.len(), report.groups[0].total), (1, 2));
        let [entry] = &report.groups[0].items[..] else {
            panic!("{report:?}");
        };
        assert_eq!((entry.name.as_str(), entry.skills), ("p 1.0.0", 2));
        assert_eq!(entry.path, "/r/plugins/cache/m/p/1.0.0");
        assert_eq!(entry.kept.as_deref(), Some("/r/plugins/cache/m/p/2.0.0"));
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
        // On disk: a directory that cannot be inspected is not suggested.
        let root = tempfile::tempdir().unwrap();
        let skills: Vec<SkillMeta> = (0..150)
            .map(|n| {
                let path = root.path().join(format!("s{n:03}/SKILL.md"));
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, format!("does {n}")).unwrap();
                SkillMeta {
                    root: root.path().to_path_buf(),
                    ..skill(path.to_str().unwrap(), &format!("does {n}"))
                }
            })
            .collect();

        let report = report(&skills, &metrics, now).unwrap();

        // All but s001, which was used five seconds ago.
        assert_eq!((report.installed, report.suggested), (150, 149));
        assert_eq!(report.groups.len(), 1);
        let unused = &report.groups[0];
        assert_eq!(unused.reason, CleanupReason::Unused);
        assert_eq!((unused.total, unused.items.len()), (149, MAX_ITEMS));
        assert_eq!(unused.items[0].last_used, Some(SECONDS_PER_DAY));
        assert_eq!(unused.items[1].last_used, None);
        assert_eq!(
            report.short_history.keys().collect::<Vec<_>>(),
            ["claude"],
            "Codex history covers the window"
        );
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
        let state = Arc::new(CleanupState {
            skills: Arc::new(ApiState::new(vec![cache])),
            metrics: Arc::new(MetricsCollector::in_memory().unwrap()),
        });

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
