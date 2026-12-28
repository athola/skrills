//! Skill loads read from agent transcripts.

use rusqlite::Row;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::{MetricsCollector, Result};

/// A load to store.
#[derive(Debug, Clone, Copy)]
pub struct NewSkillLoad<'a> {
    /// Stable id of the transcript record; storing it twice is a no-op.
    pub event_key: &'a str,
    /// CLI that recorded the load, such as `claude`.
    pub harness: &'a str,
    /// Session the skill was loaded in.
    pub session_id: &'a str,
    /// Skill name.
    pub skill_name: &'a str,
    /// Unix time, when known.
    pub loaded_at: Option<u64>,
}

/// Loads and the number of sessions they happened in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadCount {
    /// Times a skill entered a context.
    pub loads: u64,
    /// Distinct sessions with at least one load.
    pub sessions: u64,
}

/// One skill's loads.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillLoadStats {
    /// Skill name.
    pub skill_name: String,
    /// Counts over every harness.
    #[serde(flatten)]
    pub total: LoadCount,
    /// Counts per harness.
    pub by_harness: BTreeMap<String, LoadCount>,
}

/// A stored load.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SkillLoadEvent {
    /// Unique identifier.
    pub id: i64,
    /// Skill name.
    pub skill_name: String,
    /// CLI that recorded the load.
    pub harness: String,
    /// RFC 3339 time in UTC, when known.
    pub created_at: Option<String>,
}

/// Everything the dashboard shows about skill loads.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillLoadReport {
    /// Counts over every skill and harness.
    #[serde(flatten)]
    pub total: LoadCount,
    /// Counts per harness.
    pub by_harness: BTreeMap<String, LoadCount>,
    /// Every loaded skill, most loaded first.
    pub skills: Vec<SkillLoadStats>,
    /// The latest loads of each harness, newest first.
    pub recent: Vec<SkillLoadEvent>,
}

/// How the scans that fill the store are going.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadScanStatus {
    /// Unix time the first scan of every transcript finished. Until then, a
    /// skill without a load may only be waiting for its transcript.
    pub first_completed_at: Option<u64>,
    /// Unix time of the latest scan, whether or not it succeeded.
    pub last_scan_at: Option<u64>,
    /// Why the latest scan failed; `None` if it succeeded.
    pub last_error: Option<String>,
}

/// SQLite integers are signed; a later time than fits is as good as the limit.
fn sql_time(at: u64) -> i64 {
    i64::try_from(at).unwrap_or(i64::MAX)
}

/// Session ids are only unique within a harness.
const COUNTS: &str = "COUNT(*), COUNT(DISTINCT harness || ':' || session_id)";

fn count_at(row: &Row<'_>, at: usize) -> rusqlite::Result<LoadCount> {
    Ok(LoadCount {
        loads: row.get::<_, i64>(at)? as u64,
        sessions: row.get::<_, i64>(at + 1)? as u64,
    })
}

impl MetricsCollector {
    /// Stores loads not already stored, and returns how many were new.
    ///
    /// A stored load named without its plugin takes the name with it: the
    /// plugin of a synced copy may be known only at a later read.
    ///
    /// # Errors
    /// Returns an error if the database write fails; nothing is stored then.
    pub fn record_skill_loads(&self, loads: &[NewSkillLoad<'_>]) -> Result<usize> {
        let conn = self.connection();
        let tx = conn.unchecked_transaction()?;
        let mut added = 0;
        {
            let mut insert = tx.prepare(
                "INSERT OR IGNORE INTO skill_loads
                    (event_key, harness, session_id, skill_name, loaded_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut name_plugin = tx.prepare(
                "UPDATE skill_loads SET skill_name = ?2
                 WHERE event_key = ?1 AND instr(skill_name, ':') = 0
                   AND substr(?2, -length(skill_name) - 1) = ':' || skill_name",
            )?;
            for load in loads {
                let new = insert.execute((
                    load.event_key,
                    load.harness,
                    load.session_id,
                    load.skill_name,
                    load.loaded_at.and_then(|at| i64::try_from(at).ok()),
                ))?;
                if new == 0 && load.skill_name.contains(':') {
                    name_plugin.execute((load.event_key, load.skill_name))?;
                }
                added += new;
            }
        }
        tx.commit()?;
        Ok(added)
    }

    /// Summarizes the stored loads, with the latest `recent` of each harness.
    ///
    /// # Errors
    /// Returns an error if a query fails.
    pub fn skill_load_report(&self, recent: usize) -> Result<SkillLoadReport> {
        let conn = self.connection();
        let total = conn.query_row(&format!("SELECT {COUNTS} FROM skill_loads"), [], |row| {
            count_at(row, 0)
        })?;

        let by_harness = conn
            .prepare(&format!(
                "SELECT harness, {COUNTS} FROM skill_loads GROUP BY harness"
            ))?
            .query_map([], |row| Ok((row.get(0)?, count_at(row, 1)?)))?
            .collect::<rusqlite::Result<_>>()?;

        let mut per_skill: BTreeMap<String, BTreeMap<String, LoadCount>> = BTreeMap::new();
        let mut query = conn.prepare(&format!(
            "SELECT skill_name, harness, {COUNTS} FROM skill_loads GROUP BY skill_name, harness"
        ))?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, count_at(row, 2)?)))?;
        for row in rows {
            let (skill, harness, count) = row?;
            per_skill.entry(skill).or_default().insert(harness, count);
        }
        let mut skills: Vec<SkillLoadStats> = per_skill
            .into_iter()
            .map(|(skill_name, by_harness)| SkillLoadStats {
                skill_name,
                // A session belongs to one harness, so the parts add up.
                total: by_harness
                    .values()
                    .fold(LoadCount::default(), |sum, part| LoadCount {
                        loads: sum.loads + part.loads,
                        sessions: sum.sessions + part.sessions,
                    }),
                by_harness,
            })
            .collect();
        skills.sort_by_key(|skill| std::cmp::Reverse((skill.total.loads, skill.total.sessions)));

        let recent = conn
            .prepare(
                "SELECT id, skill_name, harness,
                        strftime('%Y-%m-%dT%H:%M:%SZ', loaded_at, 'unixepoch')
                 FROM (SELECT *, ROW_NUMBER() OVER (
                           PARTITION BY harness ORDER BY loaded_at DESC, id DESC
                       ) AS place FROM skill_loads)
                 WHERE place <= ?1 ORDER BY loaded_at DESC, id DESC",
            )?
            .query_map([recent as i64], |row| {
                Ok(SkillLoadEvent {
                    id: row.get(0)?,
                    skill_name: row.get(1)?,
                    harness: row.get(2)?,
                    created_at: row.get(3)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;

        Ok(SkillLoadReport {
            total,
            by_harness,
            skills,
            recent,
        })
    }

    /// Each loaded skill with its latest load, `None` if any of its loads has
    /// no readable time and so could be the latest.
    ///
    /// # Errors
    /// Returns an error if the query fails.
    pub fn last_skill_loads(&self) -> Result<Vec<(String, Option<u64>)>> {
        let conn = self.connection();
        let mut query = conn.prepare(
            "SELECT skill_name, CASE WHEN COUNT(*) = COUNT(loaded_at) THEN MAX(loaded_at) END
             FROM skill_loads GROUP BY skill_name",
        )?;
        let rows = query.query_map([], |row| {
            Ok((row.get(0)?, row.get::<_, Option<i64>>(1)?.map(|t| t as u64)))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Records that a transcript of `harness` has a record from `at`. Only the
    /// earliest is kept.
    ///
    /// # Errors
    /// Returns an error if the database write fails.
    pub fn record_history_start(&self, harness: &str, at: u64) -> Result<()> {
        self.connection().execute(
            "INSERT INTO load_history (harness, first_record_at) VALUES (?1, ?2)
             ON CONFLICT (harness) DO UPDATE
                 SET first_record_at = MIN(first_record_at, excluded.first_record_at)",
            (harness, sql_time(at)),
        )?;
        Ok(())
    }

    /// The earliest record of each harness, whether a transcript's or a stored
    /// load's: how far back "never loaded" can speak for.
    ///
    /// # Errors
    /// Returns an error if the query fails.
    pub fn load_history_starts(&self) -> Result<BTreeMap<String, u64>> {
        let conn = self.connection();
        let mut query = conn.prepare(
            "SELECT harness, MIN(at) FROM (
                 SELECT harness, loaded_at AS at FROM skill_loads WHERE loaded_at IS NOT NULL
                 UNION ALL SELECT harness, first_record_at FROM load_history
             ) GROUP BY harness",
        )?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Records a scan of every transcript that ended at `at`, with the error
    /// that stopped it if it did not finish.
    ///
    /// # Errors
    /// Returns an error if the database write fails.
    pub fn record_load_scan(&self, at: u64, outcome: std::result::Result<(), &str>) -> Result<()> {
        let completed_at = outcome.is_ok().then(|| sql_time(at));
        self.connection().execute(
            "INSERT INTO load_scans (id, first_completed_at, last_scan_at, last_error)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET
                 first_completed_at = COALESCE(first_completed_at, excluded.first_completed_at),
                 last_scan_at = excluded.last_scan_at,
                 last_error = excluded.last_error",
            (completed_at, sql_time(at), outcome.err()),
        )?;
        Ok(())
    }

    /// How the scans are going; all `None` before the first one ends.
    ///
    /// # Errors
    /// Returns an error if the query fails.
    pub fn load_scan_status(&self) -> Result<LoadScanStatus> {
        let conn = self.connection();
        let mut query =
            conn.prepare("SELECT first_completed_at, last_scan_at, last_error FROM load_scans")?;
        let mut rows = query.query_map([], |row| {
            let time =
                |at| Ok::<_, rusqlite::Error>(row.get::<_, Option<i64>>(at)?.map(|t| t as u64));
            Ok(LoadScanStatus {
                first_completed_at: time(0)?,
                last_scan_at: time(1)?,
                last_error: row.get(2)?,
            })
        })?;
        Ok(rows.next().transpose()?.unwrap_or_default())
    }

    /// Remembers transcripts whose loads are stored, as path and stamp, so a
    /// restart need not read them again.
    ///
    /// # Errors
    /// Returns an error if the database write fails; nothing is stored then.
    pub fn record_read_transcripts(&self, read: &[(&str, &str)]) -> Result<()> {
        let conn = self.connection();
        let tx = conn.unchecked_transaction()?;
        {
            let mut insert = tx
                .prepare("INSERT OR REPLACE INTO read_transcripts (path, stamp) VALUES (?1, ?2)")?;
            for transcript in read {
                insert.execute(*transcript)?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// The transcripts given to [`Self::record_read_transcripts`].
    ///
    /// # Errors
    /// Returns an error if the query fails.
    pub fn read_transcripts(&self) -> Result<Vec<(String, String)>> {
        let conn = self.connection();
        let mut query = conn.prepare("SELECT path, stamp FROM read_transcripts")?;
        let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn load<'a>(
        event_key: &'a str,
        harness: &'a str,
        session_id: &'a str,
        skill_name: &'a str,
        at: u64,
    ) -> NewSkillLoad<'a> {
        NewSkillLoad {
            event_key,
            harness,
            session_id,
            skill_name,
            loaded_at: Some(at),
        }
    }

    #[test]
    fn storing_the_same_loads_again_adds_nothing() {
        let metrics = MetricsCollector::in_memory().unwrap();
        let loads = [
            load("a", "claude", "s1", "x", 1),
            load("b", "claude", "s1", "x", 2),
        ];
        assert_eq!(metrics.record_skill_loads(&loads).unwrap(), 2);
        assert_eq!(metrics.record_skill_loads(&loads).unwrap(), 0);
        assert_eq!(metrics.skill_load_report(10).unwrap().total.loads, 2);
    }

    #[test]
    fn report_counts_loads_and_sessions_per_skill_and_harness() {
        let metrics = MetricsCollector::in_memory().unwrap();
        metrics
            .record_skill_loads(&[
                load("a", "claude", "s1", "x", 10),
                load("b", "claude", "s1", "x", 20),
                // The same session id under another harness is another session.
                load("c", "codex", "s1", "x", 30),
                load("d", "claude", "s2", "y", 40),
            ])
            .unwrap();
        let report = metrics.skill_load_report(1).unwrap();
        let count = |loads, sessions| LoadCount { loads, sessions };

        assert_eq!(report.total, count(4, 3));
        assert_eq!(report.by_harness["claude"], count(3, 2));
        assert_eq!(report.skills[0].skill_name, "x");
        assert_eq!(report.skills[0].total, count(3, 2));
        assert_eq!(report.skills[0].by_harness["claude"], count(2, 1));
        assert_eq!(report.skills[0].by_harness["codex"], count(1, 1));
        assert_eq!(report.recent.len(), 2);
        assert_eq!(report.recent[0].skill_name, "y");
        assert_eq!(
            report.recent[0].created_at.as_deref(),
            Some("1970-01-01T00:00:40Z")
        );
    }

    #[test]
    fn a_busy_harness_does_not_push_another_out_of_recent() {
        let metrics = MetricsCollector::in_memory().unwrap();
        metrics
            .record_skill_loads(&[
                load("a", "codex", "s1", "old", 1),
                load("b", "claude", "s2", "x", 10),
                load("c", "claude", "s2", "y", 20),
                load("d", "claude", "s2", "z", 30),
            ])
            .unwrap();
        let recent = metrics.skill_load_report(2).unwrap().recent;
        let names: Vec<_> = recent.iter().map(|e| e.skill_name.as_str()).collect();
        assert_eq!(names, ["z", "y", "old"]);
    }

    #[test]
    fn loads_outlive_the_retention_policy() {
        let metrics = MetricsCollector::in_memory().unwrap();
        metrics
            .record_skill_loads(&[load("a", "claude", "s1", "x", 1)])
            .unwrap();
        metrics.apply_retention_policy().unwrap();
        assert_eq!(metrics.skill_load_report(0).unwrap().total.loads, 1);
    }

    #[test]
    fn load_with_no_time_is_stored_and_listed_last() {
        let metrics = MetricsCollector::in_memory().unwrap();
        let undated = NewSkillLoad {
            loaded_at: None,
            ..load("a", "claude", "s1", "x", 0)
        };
        metrics
            .record_skill_loads(&[undated, load("b", "claude", "s1", "y", 5)])
            .unwrap();
        let recent = metrics.skill_load_report(5).unwrap().recent;
        assert_eq!(recent[1].skill_name, "x");
        assert_eq!(recent[1].created_at, None);

        // An undated load could be the latest, so it hides the dated one.
        metrics
            .record_skill_loads(&[load("c", "codex", "s2", "x", 9)])
            .unwrap();
        assert_eq!(
            metrics.last_skill_loads().unwrap(),
            [("x".to_string(), None), ("y".to_string(), Some(5))]
        );
        let starts = metrics.load_history_starts().unwrap();
        assert_eq!((starts["claude"], starts["codex"]), (5, 9));
    }

    /// A CLI can have months of transcripts and not one skill load.
    #[test]
    fn history_starts_at_the_first_transcript_record_not_the_first_load() {
        let metrics = MetricsCollector::in_memory().unwrap();
        metrics
            .record_skill_loads(&[load("a", "claude", "s1", "x", 50)])
            .unwrap();
        for (harness, at) in [("claude", 40), ("codex", 30), ("codex", 20), ("codex", 60)] {
            metrics.record_history_start(harness, at).unwrap();
        }
        let starts = metrics.load_history_starts().unwrap();
        assert_eq!((starts["claude"], starts["codex"]), (40, 20));

        // Loads stored before their transcripts were deleted reach further.
        metrics
            .record_skill_loads(&[load("b", "claude", "s0", "x", 10)])
            .unwrap();
        assert_eq!(metrics.load_history_starts().unwrap()["claude"], 10);
    }

    #[test]
    fn scan_status_keeps_the_first_success_and_the_latest_error() {
        let metrics = MetricsCollector::in_memory().unwrap();
        assert_eq!(
            metrics.load_scan_status().unwrap(),
            LoadScanStatus::default()
        );
        let status = |first_completed_at, last_scan_at, last_error: Option<&str>| LoadScanStatus {
            first_completed_at,
            last_scan_at: Some(last_scan_at),
            last_error: last_error.map(str::to_string),
        };

        metrics.record_load_scan(5, Err("disk full")).unwrap();
        let expected = status(None, 5, Some("disk full"));
        assert_eq!(metrics.load_scan_status().unwrap(), expected);

        metrics.record_load_scan(6, Ok(())).unwrap();
        assert_eq!(
            metrics.load_scan_status().unwrap(),
            status(Some(6), 6, None)
        );

        metrics.record_load_scan(7, Err("locked")).unwrap();
        let expected = status(Some(6), 7, Some("locked"));
        assert_eq!(metrics.load_scan_status().unwrap(), expected);
    }

    #[test]
    fn read_transcripts_are_remembered_with_their_latest_stamp() {
        let metrics = MetricsCollector::in_memory().unwrap();
        metrics
            .record_read_transcripts(&[("/t/a.jsonl", "1"), ("/t/b.jsonl", "1")])
            .unwrap();
        metrics
            .record_read_transcripts(&[("/t/a.jsonl", "2")])
            .unwrap();
        let mut read = metrics.read_transcripts().unwrap();
        read.sort();
        let pair = |path: &str, stamp: &str| (path.to_string(), stamp.to_string());
        assert_eq!(read, [pair("/t/a.jsonl", "2"), pair("/t/b.jsonl", "1")]);
    }

    /// The plugin of a synced copy may only be known when its transcript is
    /// read again.
    #[test]
    fn a_stored_load_takes_the_name_with_its_plugin_and_keeps_it() {
        let metrics = MetricsCollector::in_memory().unwrap();
        let named = |name| load("codex:id:x", "codex", "s1", name, 1);
        assert_eq!(metrics.record_skill_loads(&[named("x")]).unwrap(), 1);
        for name in ["p:x", "x", "p:other"] {
            assert_eq!(metrics.record_skill_loads(&[named(name)]).unwrap(), 0);
            let report = metrics.skill_load_report(1).unwrap();
            assert_eq!(report.total.loads, 1);
            assert_eq!(report.skills[0].skill_name, "p:x");
        }
    }
}
