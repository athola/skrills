//! Retention, starting a snapshot, listing and pruning.

use super::*;

#[test]
fn retention_defaults_to_thirty_days() {
    assert_eq!(retention_from(None), Duration::from_secs(30 * 86_400));
    assert_eq!(retention_from(Some("  ")), Duration::from_secs(30 * 86_400));
}

#[test]
fn retention_reads_a_number_of_days() {
    assert_eq!(retention_from(Some("7")), Duration::from_secs(7 * 86_400));
    assert_eq!(retention_from(Some("0")), Duration::ZERO);
}

#[test]
fn retention_falls_back_to_the_default_on_garbage() {
    assert_eq!(
        retention_from(Some("a week")),
        Duration::from_secs(30 * 86_400)
    );
    assert_eq!(retention_from(Some("-3")), Duration::from_secs(30 * 86_400));
}

#[test]
fn retention_reads_the_environment_variable() {
    let _lock = env_guard();
    let _env = set_env_var(RETENTION_ENV, Some("3"));
    assert_eq!(retention(), Duration::from_secs(3 * 86_400));
}

#[test]
fn default_root_lives_under_home() {
    let _lock = env_guard();
    let home = tempfile::tempdir().unwrap();
    let _env = set_env_var("HOME", Some(home.path().to_str().unwrap()));
    assert_eq!(
        default_root(),
        Some(home.path().join(".skrills").join("snapshots"))
    );
}

#[test]
fn begin_default_snapshots_under_the_homes_skrills_directory() {
    let _lock = env_guard();
    let home = tempfile::tempdir().unwrap();
    let _env = set_env_var("HOME", Some(home.path().to_str().unwrap()));
    let target = home.path().join("cfg.json");
    std::fs::write(&target, b"{}").unwrap();
    let session = begin_default().expect("a session under the temporary home");
    write_file(&target, b"{\"a\":1}").unwrap();
    drop(session);
    let root = home.path().join(".skrills").join("snapshots");
    assert_eq!(list(&root).unwrap().len(), 1);
}

#[test]
fn begin_creates_a_private_root_and_a_named_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("deep").join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    assert!(root.join("20261113T142530Z").is_dir());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
    drop(session);
}

#[test]
fn begin_in_the_same_second_picks_a_distinct_name() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    std::fs::create_dir_all(root.join("20261113T142530Z")).unwrap();
    std::fs::create_dir_all(root.join("20261113T142530Z-1")).unwrap();
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    assert!(root.join("20261113T142530Z-2").is_dir());
    drop(session);
}

#[test]
fn begin_reports_a_root_it_cannot_create() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("not-a-dir");
    std::fs::write(&file, b"x").unwrap();
    assert!(begin(&file.join("snaps")).is_err());
    assert!(begin_or_warn(&file.join("snaps")).is_none());
    assert!(!is_active());
}

#[test]
fn begin_unless_active_joins_a_running_session() {
    let tmp = tempfile::tempdir().unwrap();
    let outer = begin_at(&tmp.path().join("snaps"), at(SAMPLE)).unwrap();
    assert!(begin_unless_active(&tmp.path().join("other")).is_none());
    assert!(!tmp.path().join("other").exists());
    drop(outer);
    assert!(begin_unless_active(&tmp.path().join("other")).is_some());
}

#[test]
fn begin_prunes_snapshots_past_retention_before_starting() {
    let _lock = env_guard();
    let _env = set_env_var(RETENTION_ENV, Some("30"));
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    std::fs::create_dir_all(root.join("20200101T000000Z")).unwrap();
    let session = begin(&root).unwrap();
    assert!(!root.join("20200101T000000Z").exists());
    drop(session);
}

#[test]
fn a_sync_that_changed_nothing_leaves_no_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    drop(begin_at(&root, at(SAMPLE)).unwrap());
    assert!(list(&root).unwrap().is_empty());
}

#[test]
fn list_of_a_missing_root_is_empty() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(list(&tmp.path().join("nope")).unwrap().is_empty());
}

#[test]
fn list_of_a_root_that_is_a_file_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("file");
    std::fs::write(&file, b"x").unwrap();
    assert!(list(&file).is_err());
}

#[test]
fn list_is_newest_first_with_entry_counts_and_skips_strangers() {
    let tmp = tempfile::tempdir().unwrap();
    drop_a_recorded_change(tmp.path(), at(SAMPLE));
    let root = tmp.path().join("snaps");
    std::fs::create_dir_all(root.join("20200101T000000Z")).unwrap();
    std::fs::write(root.join("20200101T000000Z").join(MANIFEST_FILE), b"").unwrap();
    std::fs::create_dir_all(root.join("notes")).unwrap();
    std::fs::write(root.join("20990101T000000Z"), b"a file, not a snapshot").unwrap();

    let snapshots = list(&root).unwrap();
    let names: Vec<_> = snapshots.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["20261113T142530Z", "20200101T000000Z"]);
    assert_eq!(snapshots[0].entries, 1);
    assert_eq!(snapshots[0].taken_at, at(SAMPLE));
    assert_eq!(snapshots[1].entries, 0);
}

#[test]
fn list_counts_a_snapshot_with_an_unreadable_manifest_as_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    std::fs::create_dir_all(root.join("20200101T000000Z")).unwrap();
    let snapshots = list(&root).unwrap();
    assert_eq!(snapshots.len(), 1);
    assert_eq!(snapshots[0].entries, 0);
}

#[test]
fn prune_removes_only_snapshots_older_than_retention() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    for name in [
        "20261001T000000Z", // 43 days before SAMPLE
        "20261020T000000Z", // 24 days before SAMPLE
        "20261113T142530Z",
    ] {
        std::fs::create_dir_all(root.join(name)).unwrap();
    }
    std::fs::create_dir_all(root.join("keep-me")).unwrap();

    let pruned = prune(&root, at(SAMPLE), Duration::from_secs(30 * 86_400)).unwrap();
    assert_eq!(pruned, 1);
    assert!(!root.join("20261001T000000Z").exists());
    assert!(root.join("20261020T000000Z").exists());
    assert!(root.join("20261113T142530Z").exists());
    assert!(
        root.join("keep-me").exists(),
        "a directory that is not a snapshot is left alone"
    );
}

#[test]
fn prune_keeps_a_snapshot_dated_in_the_future() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    std::fs::create_dir_all(root.join("20990101T000000Z")).unwrap();
    assert_eq!(prune(&root, at(SAMPLE), Duration::ZERO).unwrap(), 0);
    assert!(root.join("20990101T000000Z").exists());
}

#[test]
fn prune_of_a_missing_root_removes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    assert_eq!(
        prune(&tmp.path().join("nope"), at(SAMPLE), Duration::ZERO).unwrap(),
        0
    );
}

#[cfg(unix)]
#[test]
fn prune_logs_and_continues_when_a_snapshot_cannot_be_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let stuck = root.join("20200101T000000Z");
    std::fs::create_dir_all(stuck.join("inner")).unwrap();
    let readable = root.join("20200102T000000Z");
    std::fs::create_dir_all(&readable).unwrap();
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o500)).unwrap();

    let pruned = prune(&root, at(SAMPLE), Duration::ZERO).unwrap();
    let stuck_survived = stuck.exists();
    std::fs::set_permissions(&stuck, std::fs::Permissions::from_mode(0o700)).unwrap();

    // A privileged user can delete the locked directory; anyone else must
    // see it skipped while the other expired snapshot still goes.
    assert!(!readable.exists());
    assert_eq!(pruned, if stuck_survived { 1 } else { 2 });
}

#[test]
fn snapshots_from_the_same_second_list_in_numeric_suffix_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    for name in [
        "20261113T142530Z-10",
        "20261113T142530Z",
        "20261113T142530Z-2",
    ] {
        std::fs::create_dir_all(root.join(name)).unwrap();
    }
    let names: Vec<_> = list(&root).unwrap().into_iter().map(|s| s.name).collect();
    assert_eq!(
        names,
        [
            "20261113T142530Z-10",
            "20261113T142530Z-2",
            "20261113T142530Z"
        ]
    );
}

#[test]
fn prune_keeps_a_snapshot_exactly_at_the_retention_limit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    std::fs::create_dir_all(root.join("20261113T142530Z")).unwrap();
    let keep = Duration::from_secs(30 * 86_400);
    assert_eq!(prune(&root, at(SAMPLE) + keep, keep).unwrap(), 0);
    assert_eq!(
        prune(&root, at(SAMPLE) + keep + Duration::from_secs(1), keep).unwrap(),
        1
    );
}
