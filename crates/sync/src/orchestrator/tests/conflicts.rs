//! Conflict baselines and the warnings they produce.

use super::*;

fn all_warnings(report: &SyncReport) -> Vec<String> {
    [
        &report.commands,
        &report.skills,
        &report.mcp_servers,
        &report.preferences,
        &report.agents,
        &report.hooks,
        &report.instructions,
        &report.plugin_assets,
    ]
    .iter()
    .flat_map(|slot| slot.warnings.clone())
    .collect()
}

/// Restores a mode changed for a test, so the tempdir can be removed
/// even when an assertion fails first.
#[cfg(unix)]
struct ModeGuard(std::path::PathBuf, u32);

#[cfg(unix)]
impl ModeGuard {
    fn set(path: &std::path::Path, mode: u32) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let old = fs::metadata(path).unwrap().permissions().mode();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        Self(path.to_path_buf(), old)
    }
}

#[cfg(unix)]
impl Drop for ModeGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;
        let _restored = fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1));
    }
}

#[test]
fn rollback_undoes_the_phases_that_wrote_when_another_phase_failed() {
    let snaps = tempdir().unwrap();
    let state = tempdir().unwrap();
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("commands")).unwrap();
    fs::write(src_dir.path().join("commands/hello.md"), "# New Hello").unwrap();
    fs::write(
        src_dir.path().join(".claude.json"),
        r#"{"mcpServers": {"s": {"command": "/bin/s"}}}"#,
    )
    .unwrap();
    fs::create_dir_all(tgt_dir.path().join("prompts")).unwrap();
    fs::write(tgt_dir.path().join("prompts/hello.md"), "# Old Hello").unwrap();
    // A malformed config.toml makes the MCP phase fail.
    fs::write(tgt_dir.path().join("config.toml"), "[unclosed\n").unwrap();

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(src_dir.path().to_path_buf()),
        CodexAdapter::with_root(tgt_dir.path().to_path_buf()),
    )
    .with_kill_switch_marker(None)
    .with_snapshot_root(Some(snaps.path().to_path_buf()))
    .with_state_root(Some(state.path().to_path_buf()))
    .sync(&SyncParams {
        sync_commands: true,
        sync_mcp_servers: true,
        ..commands_only()
    })
    .unwrap();

    assert!(!report.success, "{report:?}");
    assert_eq!(report.commands.written, 1, "{report:?}");
    let key = crate::conflict::target_key("codex", tgt_dir.path());
    let baseline = fs::read_to_string(state.path().join(format!("{key}.json")))
        .expect("the commands phase wrote, so its baseline is saved");
    assert!(baseline.contains("command:hello"), "{baseline}");
    assert!(!baseline.contains("MCP server:"), "{baseline}");

    crate::snapshot::rollback(snaps.path(), None).unwrap();
    assert_eq!(
        fs::read_to_string(tgt_dir.path().join("prompts/hello.md")).unwrap(),
        "# Old Hello"
    );
}

/// The commands directory is made read-only, so the conflict is found but
/// the writer refuses the file.
#[cfg(unix)]
#[test]
fn a_refused_write_does_not_claim_it_overwrote_the_targets_edits() {
    let rig = Ledgered::in_conflict(&["foo"]);
    let _guard = ModeGuard::set(&rig.target.path().join("commands"), 0o555);

    let before = fs::read_to_string(rig.baseline_path()).unwrap();

    let report = rig.sync(None);

    assert_eq!(report.commands.written, 0, "{report:?}");
    let warnings = all_warnings(&report);
    assert!(
        !warnings.iter().any(|w| w.contains("changed on both")),
        "{warnings:?}"
    );
    // Recording it would make the next sync overwrite the edit unwarned.
    assert_eq!(fs::read_to_string(rig.baseline_path()).unwrap(), before);
}

/// A Claude source and a Codex target holding MCP server `srv`, synced
/// once and then edited on both sides.
fn mcp_in_conflict() -> (Ledgered, impl Fn(&Ledgered) -> SyncReport) {
    let rig = Ledgered::new();
    let sync = |rig: &Ledgered| {
        SyncOrchestrator::new(
            ClaudeAdapter::with_root(rig.source.path().to_path_buf()),
            CodexAdapter::with_root(rig.target.path().to_path_buf()),
        )
        .with_kill_switch_marker(None)
        .with_state_root(Some(rig.state.path().to_path_buf()))
        .sync(&SyncParams {
            sync_commands: false,
            sync_mcp_servers: true,
            ..commands_only()
        })
        .unwrap()
    };
    let source = |arg: &str| {
        format!(r#"{{"mcpServers": {{"srv": {{"command": "/bin/srv", "args": ["{arg}"]}}}}}}"#)
    };
    Ledgered::put(rig.source.path(), ".claude.json", &source("v1"));
    assert!(sync(&rig).success);
    Ledgered::put(rig.source.path(), ".claude.json", &source("v2"));
    let config = rig.target.path().join("config.toml");
    let edited = fs::read_to_string(&config).unwrap().replace("v1", "mine");
    fs::write(&config, edited).unwrap();
    (rig, sync)
}

/// The target root is made read-only, so the conflict is found but the
/// MCP phase fails.
#[cfg(unix)]
#[test]
fn a_failed_phase_does_not_claim_it_overwrote_the_targets_edits() {
    let (rig, sync) = mcp_in_conflict();
    let _guard = ModeGuard::set(rig.target.path(), 0o555);

    let report = sync(&rig);

    assert!(!report.success, "{report:?}");
    let warnings = all_warnings(&report);
    assert!(
        !warnings.iter().any(|w| w.contains("changed on both")),
        "{warnings:?}"
    );
}

/// Codex cannot hold a `${VAR}`, so sync skips the server and the target
/// keeps its own version of it.
#[test]
fn a_server_the_target_skipped_is_not_reported_as_overwritten() {
    let (rig, sync) = mcp_in_conflict();
    let key = crate::conflict::target_key("codex", rig.target.path());
    let baseline = rig.state.path().join(format!("{key}.json"));
    let before = fs::read_to_string(&baseline).unwrap();
    Ledgered::put(
        rig.source.path(),
        ".claude.json",
        r#"{"mcpServers": {"srv": {"command": "/bin/srv", "args": ["${KEY}"]}}}"#,
    );

    let report = sync(&rig);

    assert_eq!(report.mcp_servers.written, 0, "{report:?}");
    let warnings = all_warnings(&report);
    assert!(
        !warnings.iter().any(|w| w.contains("changed on both")),
        "{warnings:?}"
    );
    assert_eq!(fs::read_to_string(&baseline).unwrap(), before);
}

#[test]
fn a_dry_run_does_not_say_it_would_overwrite_a_server_the_target_skips() {
    let (rig, _sync) = mcp_in_conflict();
    Ledgered::put(
        rig.source.path(),
        ".claude.json",
        r#"{"mcpServers": {"srv": {"command": "/bin/srv", "args": ["${KEY}"]}}}"#,
    );

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(rig.source.path().to_path_buf()),
        CodexAdapter::with_root(rig.target.path().to_path_buf()),
    )
    .with_kill_switch_marker(None)
    .with_state_root(Some(rig.state.path().to_path_buf()))
    .sync(&SyncParams {
        dry_run: true,
        sync_mcp_servers: true,
        ..SyncParams::none()
    })
    .unwrap();

    let warnings = all_warnings(&report);
    assert!(
        !warnings.iter().any(|w| w.contains("changed on both")),
        "{warnings:?}"
    );
}

/// The same skip in an interactive sync that accepts every change.
#[test]
fn an_accepted_server_the_target_skipped_keeps_its_baseline() {
    let (rig, _sync) = mcp_in_conflict();
    let key = crate::conflict::target_key("codex", rig.target.path());
    let baseline = rig.state.path().join(format!("{key}.json"));
    let before = fs::read_to_string(&baseline).unwrap();
    Ledgered::put(
        rig.source.path(),
        ".claude.json",
        r#"{"mcpServers": {"srv": {"command": "/bin/srv", "args": ["${KEY}"]}}}"#,
    );

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(rig.source.path().to_path_buf()),
        CodexAdapter::with_root(rig.target.path().to_path_buf()),
    )
    .with_kill_switch_marker(None)
    .with_state_root(Some(rig.state.path().to_path_buf()))
    .with_decider(deciding(|_| crate::decision::Decision::Accept))
    .sync(&SyncParams {
        interactive: true,
        sync_mcp_servers: true,
        ..SyncParams::none()
    })
    .unwrap();
    assert!(report.success);

    assert_eq!(fs::read_to_string(&baseline).unwrap(), before);
}

#[test]
fn a_target_read_failure_neither_warns_nor_erases_the_items_baseline() {
    let (rig, sync) = mcp_in_conflict();
    let key = crate::conflict::target_key("codex", rig.target.path());
    let baseline = rig.state.path().join(format!("{key}.json"));
    let before = fs::read_to_string(&baseline).unwrap();
    fs::write(rig.target.path().join("config.toml"), "[unclosed\n").unwrap();

    let report = sync(&rig);

    assert!(!report.success, "{report:?}");
    let warnings = all_warnings(&report);
    assert!(
        !warnings.iter().any(|w| w.contains("changed on both")),
        "{warnings:?}"
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("MCP servers sync failed")),
        "{warnings:?}"
    );
    assert_eq!(fs::read_to_string(&baseline).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn a_sync_whose_conflict_baseline_cannot_be_saved_still_succeeds_and_says_so() {
    let rig = Ledgered::new();
    Ledgered::put(rig.source.path(), "commands/foo.md", "# v1\n");
    let _guard = ModeGuard::set(rig.state.path(), 0o555);

    let report = rig.sync(None);

    assert!(report.success, "{report:?}");
    assert!(rig.target.path().join("commands/foo.md").exists());
    assert!(
        all_warnings(&report)
            .iter()
            .any(|w| w.contains("conflict baseline could not be saved")),
        "{report:?}"
    );
}

#[test]
fn an_unknown_version_baseline_is_left_alone_and_the_report_says_so() {
    let rig = Ledgered::new();
    Ledgered::put(rig.source.path(), "commands/foo.md", "# v1\n");
    let newer = r#"{"version": 99, "items": {}}"#;
    fs::write(rig.baseline_path(), newer).unwrap();

    let report = rig.sync(None);

    assert!(report.success, "{report:?}");
    assert_eq!(fs::read_to_string(rig.baseline_path()).unwrap(), newer);
    assert!(
        all_warnings(&report)
            .iter()
            .any(|w| w.contains("version 99") && w.contains("left as it is")),
        "{report:?}"
    );
    assert!(report.summary.contains("version 99"), "{}", report.summary);
}

#[test]
fn a_sync_whose_snapshot_cannot_start_says_so_in_the_report() {
    let tmp = tempdir().unwrap();
    // A regular file where `~/.skrills` belongs.
    let skrills_home = tmp.path().join(".skrills");
    fs::write(&skrills_home, "not a directory").unwrap();
    let rig = Ledgered::new();
    Ledgered::put(rig.source.path(), "commands/foo.md", "# v1\n");

    let report = rig.sync(Some(skrills_home.join("snapshots")));

    assert!(report.success, "{report:?}");
    assert!(rig.target.path().join("commands/foo.md").exists());
    let warnings = all_warnings(&report);
    assert!(
        warnings
            .iter()
            .any(|w| w.contains("not snapshotted")
                && w.contains("`skrills sync-rollback` cannot undo")),
        "{warnings:?}"
    );
    assert!(
        report.summary.contains("not snapshotted"),
        "{}",
        report.summary
    );
}

#[test]
fn a_conflict_warning_names_one_item_by_kind_and_more_by_count() {
    let one = Ledgered::in_conflict(&["foo"]).sync(None);
    let two = Ledgered::in_conflict(&["bar", "foo"]).sync(None);

    assert!(
        one.commands
            .warnings
            .iter()
            .any(|w| w.starts_with("command changed on both") && w.ends_with(": foo")),
        "{:?}",
        one.commands.warnings
    );
    assert!(
        two.commands
            .warnings
            .iter()
            .any(|w| w.starts_with("2 commands changed on both") && w.ends_with(": bar, foo")),
        "{:?}",
        two.commands.warnings
    );
}

/// A target whose commands cannot be read, with a baseline for `foo`.
fn unreadable_commands_target(
    root: &std::path::Path,
    state: &std::path::Path,
) -> crate::adapters::traits::MockAgentAdapter {
    use crate::adapters::traits::{FieldSupport, MockAgentAdapter};
    let key = crate::conflict::target_key("mock", root);
    let baseline = r#"{"version": 1, "items": {"command:foo": {"source": "s", "target": "t"}}}"#;
    fs::write(state.join(format!("{key}.json")), baseline).unwrap();
    let mut target = MockAgentAdapter::new();
    target
        .expect_plugins_loaded_natively()
        .returning(std::collections::HashSet::new);
    target.expect_name().return_const("mock".to_string());
    let root = root.to_path_buf();
    target.expect_config_root().returning(move || root.clone());
    target.expect_write_support().returning(|| FieldSupport {
        commands: true,
        ..FieldSupport::default()
    });
    target
        .expect_read_commands()
        .returning(|_| Err(anyhow::anyhow!("permission denied")));
    target.expect_write_commands().returning(|items| {
        Ok(WriteReport {
            written: items.len(),
            ..WriteReport::default()
        })
    });
    target
}

#[test]
fn an_unreadable_target_says_conflicts_were_not_checked_and_the_preview_counts_every_item() {
    let rig = Ledgered::new();
    Ledgered::put(rig.source.path(), "commands/foo.md", "# v1\n");
    let sync = |dry_run: bool| {
        SyncOrchestrator::new(
            ClaudeAdapter::with_root(rig.source.path().to_path_buf()),
            unreadable_commands_target(rig.target.path(), rig.state.path()),
        )
        .with_kill_switch_marker(None)
        .with_state_root(Some(rig.state.path().to_path_buf()))
        .sync(&SyncParams {
            dry_run,
            ..commands_only()
        })
        .unwrap()
    };

    let preview = sync(true);
    let plain = sync(false);

    assert_eq!(preview.commands.written, 1, "{preview:?}");
    let unchecked = "Conflicts were not checked for commands: could not read the target";
    for report in [&preview, &plain] {
        assert!(
            report
                .commands
                .warnings
                .iter()
                .any(|w| w.starts_with(unchecked)),
            "{:?}",
            report.commands.warnings
        );
    }
    assert!(
        preview
            .commands
            .warnings
            .iter()
            .any(|w| w.contains("so every item counts as a write")),
        "{:?}",
        preview.commands.warnings
    );
}
