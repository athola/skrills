//! Copies skill loads from agent transcripts into the metrics store.

use anyhow::Result;
use skrills_intelligence::{CliDirs, LoadScanner};
use skrills_metrics::{MetricsCollector, NewSkillLoad};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Time between scans. A scan reads only transcripts that changed.
const SCAN_INTERVAL: Duration = Duration::from_secs(60);

/// Stores the loads in new or changed transcripts, how far back each CLI's
/// go, and which were read. Returns how many loads were new.
pub(crate) fn import_loads(
    scanner: &mut LoadScanner,
    dirs: &CliDirs,
    metrics: &MetricsCollector,
) -> Result<usize> {
    let mut added = 0;
    let scan = scanner.scan_dirs(dirs, |loads| {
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
    });
    // Also after a failure: what was read before it is stored. The history
    // comes first, since a file recorded as read is not read for it again.
    for (harness, start) in scanner.history_starts() {
        metrics.record_history_start(harness.as_str(), start)?;
    }
    let read = scanner.take_newly_read();
    let read: Vec<_> = read
        .iter()
        // A path that is not UTF-8 could not be matched again.
        .filter_map(|(path, stamp)| Some((path.to_str()?, stamp.as_str())))
        .collect();
    metrics.record_read_transcripts(&read)?;
    scan?;
    Ok(added)
}

/// Imports now and then every [`SCAN_INTERVAL`], until dropped, and records
/// how each scan went. Scans run on the blocking pool, so startup and requests
/// do not wait for them.
pub(crate) async fn import_loads_forever(home: PathBuf, metrics: Arc<MetricsCollector>) {
    let dirs = Arc::new(CliDirs::from_env(&home));
    let mut scanner = None;
    let mut ticks = tokio::time::interval(SCAN_INTERVAL);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        ticks.tick().await;
        let (dirs, store) = (Arc::clone(&dirs), Arc::clone(&metrics));
        let used = scanner.take();
        let scan = tokio::task::spawn_blocking(move || {
            let mut scanner = used.unwrap_or_else(|| resumed(&store));
            let result = import_loads(&mut scanner, &dirs, &store);
            record_outcome(
                &store,
                result.as_ref().map(|_| ()).map_err(|e| format!("{e:#}")),
            );
            (scanner, result)
        });
        match scan.await {
            Ok((used, result)) => {
                scanner = Some(used);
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
                record_outcome(&metrics, Err(format!("the import stopped: {e}")));
                return;
            }
        }
    }
}

/// A scanner that skips the transcripts an earlier server read.
fn resumed(metrics: &MetricsCollector) -> LoadScanner {
    match metrics.read_transcripts() {
        Ok(read) => LoadScanner::resume(
            read.into_iter()
                .map(|(path, stamp)| (PathBuf::from(path), stamp)),
        ),
        Err(e) => {
            // Reading everything again stores nothing twice.
            tracing::warn!(target: "skrills::usage", error = %e, "Reading every transcript again");
            LoadScanner::default()
        }
    }
}

fn record_outcome(metrics: &MetricsCollector, outcome: std::result::Result<(), String>) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    if let Err(e) = metrics.record_load_scan(now, outcome.as_ref().copied().map_err(String::as_str))
    {
        tracing::warn!(target: "skrills::usage", error = %e, "Could not record the scan");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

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
        let dirs = CliDirs::new(home.path(), None, None);
        let metrics = MetricsCollector::in_memory().unwrap();

        // A fresh scanner stands for a server restart that reads all again.
        let import = || import_loads(&mut LoadScanner::default(), &dirs, &metrics).unwrap();
        assert_eq!(import(), 3);
        assert_eq!(import(), 0);
        std::fs::remove_dir_all(home.path().join(".claude")).unwrap();
        assert_eq!(import(), 0);

        let report = metrics.skill_load_report(10).unwrap();
        assert_eq!((report.total.loads, report.total.sessions), (3, 2));
        assert_eq!(report.skills.len(), 1, "{:?}", report.skills);
        assert_eq!(report.skills[0].by_harness["claude"].loads, 2);
        assert_eq!(report.skills[0].by_harness["codex"].loads, 1);
    }

    /// The database file itself, so a new column cannot slip past.
    #[test]
    fn no_prompt_text_reaches_the_database() {
        let home = tempfile::tempdir().unwrap();
        write_transcripts(home.path());
        let dirs = CliDirs::new(home.path(), None, None);
        let store = tempfile::tempdir().unwrap();
        let metrics = MetricsCollector::persistent(store.path().join("metrics.db")).unwrap();

        import_loads(&mut LoadScanner::default(), &dirs, &metrics).unwrap();

        let mut stored = Vec::new();
        for file in std::fs::read_dir(store.path()).unwrap() {
            stored.extend(std::fs::read(file.unwrap().path()).unwrap());
        }
        let holds = |text: &str| {
            stored
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        };
        assert!(holds("p:x"), "the loads are not in the files looked at");
        assert!(!holds(SECRET));
    }

    #[test]
    fn a_restart_skips_what_was_read_and_keeps_the_history_starts() {
        let home = tempfile::tempdir().unwrap();
        write_transcripts(home.path());
        let dirs = CliDirs::new(home.path(), None, None);
        let metrics = MetricsCollector::in_memory().unwrap();
        import_loads(&mut resumed(&metrics), &dirs, &metrics).unwrap();
        let starts = metrics.load_history_starts().unwrap();
        assert_eq!(starts.len(), 2, "{starts:?}");

        let mut scanner = resumed(&metrics);
        import_loads(&mut scanner, &dirs, &metrics).unwrap();

        assert_eq!(
            scanner.history_starts().count(),
            0,
            "a transcript was read again"
        );
        assert_eq!(metrics.load_history_starts().unwrap(), starts);
    }
}
