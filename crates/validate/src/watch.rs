//! Watch mode for auto-revalidation on file changes.
//!
//! Monitors skill directories and revalidates when files change,
//! with debouncing to prevent excessive revalidation.

use crate::{validate_skill, ValidationResult, ValidationSummary, ValidationTarget};
use anyhow::Result;
use notify::{Config as NotifyConfig, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Configuration for the validation watch loop.
#[derive(Debug, Clone)]
pub struct WatchConfig {
    /// Directories to watch for changes.
    pub paths: Vec<PathBuf>,
    /// Debounce interval in milliseconds.
    pub debounce_ms: u64,
    /// Validation target (Claude, Codex, etc.).
    pub target: ValidationTarget,
    /// Only show skills with errors.
    pub errors_only: bool,
}

impl WatchConfig {
    /// Creates a new `WatchConfig` with the given paths and target.
    pub fn new(paths: Vec<PathBuf>, target: ValidationTarget) -> Self {
        Self {
            paths,
            debounce_ms: 300,
            target,
            errors_only: false,
        }
    }

    /// Sets the debounce interval in milliseconds.
    pub fn with_debounce_ms(mut self, ms: u64) -> Self {
        self.debounce_ms = ms;
        self
    }

    /// Sets whether to show only errors.
    pub fn with_errors_only(mut self, errors_only: bool) -> Self {
        self.errors_only = errors_only;
        self
    }
}

/// What the watcher reported within one debounce window.
#[derive(Default)]
struct Batch {
    changed: HashSet<PathBuf>,
    /// One message per different problem the watcher had. Nothing scans the
    /// directories again, so a change it missed stays missed until the file
    /// changes once more.
    problems: std::collections::BTreeSet<String>,
}

impl Batch {
    /// Adds the paths `event` changed. Reads are left out: validating a skill
    /// opens it, which would report it changed again.
    fn add(&mut self, event: notify::Result<notify::Event>) {
        match event {
            Err(e) => {
                self.problems.insert(e.to_string());
            }
            Ok(event) => {
                if event.need_rescan() {
                    self.problems
                        .insert("too many changes at once for the file watcher".to_string());
                }
                if !event.kind.is_access() {
                    self.changed.extend(event.paths);
                }
            }
        }
    }
}

/// Validates a single SKILL.md file and returns the result if the path qualifies.
///
/// Returns `None` if the path belongs to no SKILL.md, which includes one that
/// was just deleted, and an error if the SKILL.md is there but cannot be read.
pub fn validate_changed_file(
    path: &Path,
    target: ValidationTarget,
) -> Option<Result<ValidationResult>> {
    // Another file of a skill revalidates the SKILL.md beside it.
    let skill_path = path.with_file_name("SKILL.md");
    match std::fs::read_to_string(&skill_path) {
        Ok(content) => Some(Ok(validate_skill(&skill_path, &content, target))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => Some(Err(
            anyhow::Error::new(e).context(format!("could not read {}", skill_path.display()))
        )),
    }
}

/// Validates each skill behind `changed` once, however many of its files are
/// in it. The second list has one message per skill that could not be read;
/// `errors_only` keeps those.
fn validate_changed(
    changed: &HashSet<PathBuf>,
    target: ValidationTarget,
    errors_only: bool,
) -> (Vec<ValidationResult>, Vec<String>) {
    let (mut results, mut unreadable) = (Vec::new(), Vec::new());
    for outcome in changed
        .iter()
        .filter_map(|path| validate_changed_file(path, target))
    {
        match outcome {
            Ok(result) if errors_only && !result.has_errors() => {}
            Ok(result) => results.push(result),
            Err(e) => unreadable.push(format!("{e:#}")),
        }
    }
    results.sort_by(|a, b| a.path.cmp(&b.path));
    results.dedup_by(|a, b| a.path == b.path);
    unreadable.sort();
    unreadable.dedup();
    (results, unreadable)
}

/// Formats and prints a single validation result with pass/fail indicators.
pub fn print_result(result: &ValidationResult) {
    let claude_icon = if result.claude_valid {
        "\x1b[32mPASS\x1b[0m"
    } else {
        "\x1b[31mFAIL\x1b[0m"
    };
    let codex_icon = if result.codex_valid {
        "\x1b[32mPASS\x1b[0m"
    } else {
        "\x1b[31mFAIL\x1b[0m"
    };
    let copilot_icon = if result.copilot_valid {
        "\x1b[32mPASS\x1b[0m"
    } else {
        "\x1b[31mFAIL\x1b[0m"
    };

    println!(
        "  {} [Claude: {}] [Codex: {}] [Copilot: {}]",
        result.path.display(),
        claude_icon,
        codex_icon,
        copilot_icon,
    );

    for issue in &result.issues {
        let severity_color = match issue.severity {
            crate::Severity::Error => "\x1b[31m",
            crate::Severity::Warning => "\x1b[33m",
            crate::Severity::Info => "\x1b[36m",
        };
        let location = match issue.line {
            Some(line) => format!(":{}", line),
            None => String::new(),
        };
        println!(
            "    {}{:?}\x1b[0m{}: {}",
            severity_color, issue.severity, location, issue.message
        );
    }
}

/// Prints a summary line for a set of results.
pub fn print_watch_summary(results: &[ValidationResult]) {
    let summary = ValidationSummary::from_results(results);
    let all_pass = summary.error_count == 0;
    let status = if all_pass {
        "\x1b[32mAll checks passed\x1b[0m"
    } else {
        "\x1b[31mValidation errors found\x1b[0m"
    };
    println!(
        "  {} ({} skills, {} errors, {} warnings)",
        status, summary.total, summary.error_count, summary.warning_count
    );
}

/// Runs the watch loop until the process is stopped (Ctrl+C) or the watcher
/// is dropped.
///
/// On each batch of file changes (debounced), revalidates affected SKILL.md
/// files and prints results inline.
pub fn run_watch_loop(config: &WatchConfig) -> Result<()> {
    let (tx, rx) = mpsc::channel();
    let debounce = Duration::from_millis(config.debounce_ms);

    let mut watcher = RecommendedWatcher::new(
        move |event: notify::Result<notify::Event>| {
            let _ = tx.send(event);
        },
        NotifyConfig::default(),
    )?;

    for path in &config.paths {
        if path.exists() {
            watcher.watch(path.as_path(), RecursiveMode::Recursive)?;
            tracing::info!(path = %path.display(), "Watching directory");
        } else {
            tracing::warn!(path = %path.display(), "Watch path does not exist, skipping");
        }
    }

    println!(
        "\x1b[1mWatching {} director{} for changes (debounce: {}ms)...\x1b[0m",
        config.paths.len(),
        if config.paths.len() == 1 { "y" } else { "ies" },
        config.debounce_ms
    );
    println!("Press Ctrl+C to stop.\n");

    while let Some(batch) = next_batch(&rx, debounce) {
        for problem in &batch.problems {
            println!(
                "  \x1b[33mWARNING\x1b[0m {problem}; a change may have been missed, so save the file again or run `skrills validate`"
            );
        }
        let (results, unreadable) =
            validate_changed(&batch.changed, config.target, config.errors_only);
        for message in &unreadable {
            println!("  \x1b[31mERROR\x1b[0m {message}");
        }

        if !results.is_empty() {
            println!(
                "\x1b[1m[{}] Revalidating {} file{}...\x1b[0m",
                chrono_now(),
                results.len(),
                if results.len() == 1 { "" } else { "s" }
            );
            for result in &results {
                print_result(result);
            }
            print_watch_summary(&results);
            println!();
        }
    }
    Ok(())
}

/// Waits for a change and gathers what follows it within `debounce`, or
/// returns `None` once the watcher is gone.
fn next_batch(
    rx: &mpsc::Receiver<notify::Result<notify::Event>>,
    debounce: Duration,
) -> Option<Batch> {
    let mut batch = Batch::default();
    batch.add(rx.recv().ok()?);
    let deadline = Instant::now() + debounce;
    loop {
        // Events that never pause must not hold the batch back.
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Some(batch);
        }
        match rx.recv_timeout(remaining) {
            Ok(event) => batch.add(event),
            Err(mpsc::RecvTimeoutError::Timeout) => return Some(batch),
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// Returns a human-readable timestamp (HH:MM:SS).
fn chrono_now() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let secs = now % 60;
    let mins = (now / 60) % 60;
    let hours = (now / 3600) % 24;
    format!("{:02}:{:02}:{:02}", hours, mins, secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watch_config_defaults() {
        let config = WatchConfig::new(vec![PathBuf::from("/tmp/skills")], ValidationTarget::All);
        assert_eq!(config.debounce_ms, 300);
        assert!(!config.errors_only);
        assert_eq!(config.paths.len(), 1);
    }

    #[test]
    fn watch_config_builder() {
        let config = WatchConfig::new(
            vec![PathBuf::from("/tmp/a"), PathBuf::from("/tmp/b")],
            ValidationTarget::Codex,
        )
        .with_debounce_ms(500)
        .with_errors_only(true);

        assert_eq!(config.debounce_ms, 500);
        assert!(config.errors_only);
        assert_eq!(config.paths.len(), 2);
    }

    #[test]
    fn validate_changed_file_non_skill_returns_none() {
        // A path that doesn't exist and isn't SKILL.md
        let result =
            validate_changed_file(Path::new("/nonexistent/README.md"), ValidationTarget::All);
        assert!(result.is_none());
    }

    #[test]
    fn validate_changed_file_skill_md() {
        use tempfile::TempDir;
        let dir = TempDir::new().unwrap();
        let skill_path = dir.path().join("SKILL.md");
        std::fs::write(
            &skill_path,
            "---\nname: test-skill\ndescription: A test\n---\n# Test\nBody.",
        )
        .unwrap();

        let result = validate_changed_file(&skill_path, ValidationTarget::All);
        let result = result.unwrap().unwrap();
        assert!(result.claude_valid);
        assert!(result.codex_valid);
    }

    #[test]
    fn validate_changed_file_sibling_triggers_skill() {
        use tempfile::TempDir;
        let dir = TempDir::new().unwrap();
        let skill_path = dir.path().join("SKILL.md");
        std::fs::write(
            &skill_path,
            "---\nname: sibling-test\ndescription: A test\n---\n# Test\nBody.",
        )
        .unwrap();

        // A sibling file change should still trigger validation of SKILL.md
        let helper_path = dir.path().join("helper.sh");
        std::fs::write(&helper_path, "#!/bin/bash\necho hello").unwrap();

        let result = validate_changed_file(&helper_path, ValidationTarget::All);
        let result = result.unwrap().unwrap();
        assert_eq!(result.name, "sibling-test");
    }

    /// What the watch loop collects from `rx`, or `None` when it would stop.
    fn collect(
        rx: &mpsc::Receiver<notify::Result<notify::Event>>,
        debounce: Duration,
    ) -> Option<HashSet<PathBuf>> {
        next_batch(rx, debounce).map(|batch| batch.changed)
    }

    #[test]
    fn a_dropped_watcher_stops_the_loop() {
        let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
        drop(tx);

        assert!(collect(&rx, Duration::from_millis(50)).is_none());
    }

    #[test]
    fn events_within_the_debounce_window_are_aggregated() {
        let (tx, rx) = mpsc::channel();
        let debounce = Duration::from_millis(100);

        // Send two events with different paths
        tx.send(Ok(notify::Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![PathBuf::from("/a/SKILL.md")],
            attrs: Default::default(),
        }))
        .unwrap();

        tx.send(Ok(notify::Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![PathBuf::from("/b/SKILL.md")],
            attrs: Default::default(),
        }))
        .unwrap();

        let result = collect(&rx, debounce);
        assert!(result.is_some());
        let paths = result.unwrap();
        assert_eq!(paths.len(), 2);
        assert!(paths.contains(&PathBuf::from("/a/SKILL.md")));
        assert!(paths.contains(&PathBuf::from("/b/SKILL.md")));
    }

    #[test]
    fn a_path_changed_twice_is_reported_once() {
        let (tx, rx) = mpsc::channel();
        let debounce = Duration::from_millis(100);

        // Send same path twice
        let path = PathBuf::from("/a/SKILL.md");
        tx.send(Ok(notify::Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![path.clone()],
            attrs: Default::default(),
        }))
        .unwrap();

        tx.send(Ok(notify::Event {
            kind: notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )),
            paths: vec![path.clone()],
            attrs: Default::default(),
        }))
        .unwrap();

        let result = collect(&rx, debounce);
        assert!(result.is_some());
        let paths = result.unwrap();
        assert_eq!(paths.len(), 1);
    }

    /// Validating a skill opens it, so counting reads as changes revalidates
    /// it forever.
    #[test]
    fn reading_a_file_is_not_a_change() {
        let (tx, rx) = mpsc::channel();
        // One read starts the wait and one lands in the debounce window.
        for path in ["/a/SKILL.md", "/b/SKILL.md"] {
            tx.send(Ok(notify::Event {
                kind: notify::EventKind::Access(notify::event::AccessKind::Open(
                    notify::event::AccessMode::Any,
                )),
                paths: vec![PathBuf::from(path)],
                attrs: Default::default(),
            }))
            .unwrap();
        }

        let paths = collect(&rx, Duration::from_millis(20)).unwrap();

        assert!(paths.is_empty(), "{paths:?}");
    }

    #[test]
    fn a_skill_changed_with_its_neighbours_is_validated_once() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("SKILL.md");
        std::fs::write(&skill, "---\nname: a\ndescription: d\n---\nbody\n").unwrap();
        let changed = HashSet::from([skill, dir.path().join(".SKILL.md.swp")]);

        let (results, unreadable) = validate_changed(&changed, ValidationTarget::All, false);

        assert_eq!(results.len(), 1);
        assert!(unreadable.is_empty(), "{unreadable:?}");
    }

    #[test]
    fn a_changed_skill_that_cannot_be_read_is_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("SKILL.md");
        std::fs::write(&skill, b"---\nname: a\n---\n\xff\xfe\n").unwrap();
        let changed = HashSet::from([skill.clone(), dir.path().join("helper.sh")]);

        let (results, unreadable) = validate_changed(&changed, ValidationTarget::All, true);

        assert!(results.is_empty());
        assert_eq!(unreadable.len(), 1, "{unreadable:?}");
        assert!(
            unreadable[0].contains(&skill.display().to_string()),
            "{unreadable:?}"
        );
    }

    #[test]
    fn a_deleted_skill_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let changed = HashSet::from([dir.path().join("SKILL.md")]);

        let (results, unreadable) = validate_changed(&changed, ValidationTarget::All, false);

        assert!(results.is_empty());
        assert!(unreadable.is_empty(), "{unreadable:?}");
    }

    #[test]
    fn chrono_now_format() {
        let ts = chrono_now();
        // Should be HH:MM:SS format
        assert_eq!(ts.len(), 8);
        assert_eq!(&ts[2..3], ":");
        assert_eq!(&ts[5..6], ":");
    }

    fn changed_event(path: &str) -> notify::Result<notify::Event> {
        Ok(
            notify::Event::new(notify::EventKind::Modify(notify::event::ModifyKind::Data(
                notify::event::DataChange::Content,
            )))
            .add_path(PathBuf::from(path)),
        )
    }

    /// Watcher errors used to be dropped, or logged at trace, though a change
    /// they hide is never picked up later.
    #[test]
    fn watcher_errors_are_kept_beside_the_changes() {
        let (tx, rx) = mpsc::channel();
        tx.send(Err(notify::Error::generic("first"))).unwrap();
        tx.send(changed_event("/a/SKILL.md")).unwrap();
        for _ in 0..2 {
            tx.send(Err(notify::Error::generic("repeated"))).unwrap();
        }
        tx.send(changed_event("/b/SKILL.md")).unwrap();
        tx.send(Ok(
            notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan)
        ))
        .unwrap();

        let batch = next_batch(&rx, Duration::from_millis(150))
            .expect("a watcher error must not stop the loop");

        assert_eq!(
            batch.changed,
            HashSet::from(["/a/SKILL.md".into(), "/b/SKILL.md".into()])
        );
        let problems: Vec<_> = batch.problems.into_iter().collect();
        assert_eq!(
            problems,
            [
                "first",
                "repeated",
                "too many changes at once for the file watcher"
            ]
        );
    }
}
