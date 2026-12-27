//! Copies skill loads from agent transcripts into the metrics store.

use anyhow::Result;
use skrills_intelligence::LoadScanner;
use skrills_metrics::{MetricsCollector, NewSkillLoad};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// Time between scans. A scan reads only transcripts that changed.
const SCAN_INTERVAL: Duration = Duration::from_secs(60);

/// Stores the loads in new or changed transcripts under `home`. Returns how
/// many were new.
pub(crate) fn import_loads(
    scanner: &mut LoadScanner,
    home: &Path,
    metrics: &MetricsCollector,
) -> Result<usize> {
    let mut added = 0;
    scanner.scan(home, |loads| {
        let rows: Vec<NewSkillLoad<'_>> = loads
            .iter()
            .map(|load| NewSkillLoad {
                event_key: &load.event_key,
                harness: load.harness.as_str(),
                session_id: &load.session_id,
                skill_name: &load.skill,
                loaded_at: load.loaded_at,
            })
            .collect();
        added += metrics.record_skill_loads(&rows)?;
        Ok(())
    })?;
    Ok(added)
}

/// Imports now and then every [`SCAN_INTERVAL`], until dropped. Scans run on
/// the blocking pool, so startup and requests do not wait for them.
pub(crate) async fn import_loads_forever(home: PathBuf, metrics: Arc<MetricsCollector>) {
    let mut scanner = LoadScanner::default();
    let mut ticks = tokio::time::interval(SCAN_INTERVAL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let (home, metrics) = (home.clone(), metrics.clone());
        let scan = tokio::task::spawn_blocking(move || {
            let result = import_loads(&mut scanner, &home, &metrics);
            (scanner, result)
        });
        match scan.await {
            Ok((used, result)) => {
                scanner = used;
                match result {
                    Ok(0) => {}
                    Ok(added) => {
                        tracing::info!(target: "skrills::usage", added, "Imported skill loads")
                    }
                    Err(e) => tracing::warn!(
                        target: "skrills::usage",
                        error = %e,
                        "Could not store skill loads; retrying at the next scan"
                    ),
                }
            }
            Err(e) => {
                tracing::warn!(target: "skrills::usage", error = %e, "Skill load import stopped");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &str = "do not store this prompt";

    /// One Claude and one Codex session using the same skill.
    fn write_transcripts(home: &Path) {
        let claude = home.join(".claude/projects/p");
        let codex = home.join(".codex/sessions/2026/12/01");
        std::fs::create_dir_all(&claude).unwrap();
        std::fs::create_dir_all(&codex).unwrap();
        let call = r#"{"type":"assistant","timestamp":"2026-12-01T10:00:00Z","message":{"content":[{"type":"tool_use","id":"ID","name":"Skill","input":{"skill":"p:x"}}]}}"#;
        let result =
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"ID"}]}}"#;
        let log = [
            format!(r#"{{"type":"user","message":{{"role":"user","content":"{SECRET}"}}}}"#),
            call.replace("ID", "a"),
            result.replace("ID", "a"),
            call.replace("ID", "b"),
            result.replace("ID", "b"),
            r#"{"type":"system","subtype":"compact_boundary"}"#.to_string(),
            call.replace("ID", "c"),
            result.replace("ID", "c"),
        ];
        std::fs::write(claude.join("s1.jsonl"), log.join("\n")).unwrap();
        let args = r#"{\"cmd\":\"cat ~/.codex/skills/plugins/cache/m/p/1.0.0/skills/x/SKILL.md\"}"#;
        let log = format!(
            r#"{{"type":"response_item","timestamp":"2026-12-01T11:00:00Z","payload":{{"type":"function_call","name":"exec_command","call_id":"d","arguments":"{args}"}}}}"#
        );
        let output = r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"d","output":"Exit code: 0\nOutput:\n"}}"#;
        std::fs::write(codex.join("r1.jsonl"), format!("{log}\n{output}")).unwrap();
    }

    #[test]
    fn import_is_repeatable_split_by_harness_and_outlives_the_transcripts() {
        let home = tempfile::tempdir().unwrap();
        write_transcripts(home.path());
        let metrics = MetricsCollector::in_memory().unwrap();

        // A fresh scanner stands for a server restart.
        let import = || import_loads(&mut LoadScanner::default(), home.path(), &metrics).unwrap();
        assert_eq!(import(), 3);
        assert_eq!(import(), 0);
        std::fs::remove_dir_all(home.path().join(".claude")).unwrap();
        assert_eq!(import(), 0);

        let report = metrics.skill_load_report(10).unwrap();
        assert_eq!((report.total.loads, report.total.sessions), (3, 2));
        assert_eq!(report.skills.len(), 1, "{:?}", report.skills);
        assert_eq!(report.skills[0].by_harness["claude"].loads, 2);
        assert_eq!(report.skills[0].by_harness["codex"].loads, 1);
        assert!(!serde_json::to_string(&report).unwrap().contains(SECRET));
    }
}
