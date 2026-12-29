//! Snapshots whose sync is still running, and claims during rollback.

use super::*;

/// A finished snapshot at [`SAMPLE`], and a session a minute later that
/// has recorded a change and is still open.
fn finished_and_open_snapshot(base: &Path, root: &Path) -> (PathBuf, WriteSession) {
    let target = base.join("t.txt");
    std::fs::write(&target, b"v1").unwrap();
    let first = begin_at(root, at(SAMPLE)).unwrap();
    write_file(&target, b"v2").unwrap();
    drop(first);
    let open = begin_at(root, at(SAMPLE + 60)).unwrap();
    write_file(&target, b"v3").unwrap();
    (target, open)
}

#[test]
fn rollback_skips_a_snapshot_whose_session_is_still_open() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let (_target, open) = finished_and_open_snapshot(tmp.path(), &root);

    let report = rollback(&root, None);
    drop(open);

    let report = report.unwrap();
    assert_eq!(report.snapshot, "20261113T142530Z");
    assert_eq!(report.skipped_in_use, ["20261113T142630Z"]);
}

#[test]
fn rollback_refuses_a_named_snapshot_whose_session_is_still_open() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let (target, open) = finished_and_open_snapshot(tmp.path(), &root);

    let refused = rollback(&root, Some("20261113T142630Z"));
    drop(open);

    let err = refused.unwrap_err();
    assert!(err.to_string().contains("still running"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"v3");
}

#[test]
fn retention_zero_does_not_prune_an_open_session() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let (_target, open) = finished_and_open_snapshot(tmp.path(), &root);

    let pruned = prune(&root, at(SAMPLE + 86_400), Duration::ZERO);
    let open_survived = root.join("20261113T142630Z").is_dir();
    drop(open);

    assert_eq!(pruned.unwrap(), 1);
    assert!(open_survived);
    assert!(!root.join("20261113T142530Z").exists());
}

#[test]
fn rollback_with_only_an_open_session_says_its_sync_is_still_running() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let target = tmp.path().join("t.txt");
    std::fs::write(&target, b"v1").unwrap();
    let open = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&target, b"v2").unwrap();

    let refused = rollback(&root, None);
    drop(open);

    let err = refused.unwrap_err();
    assert!(err.to_string().contains("still running"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"v2");
}

#[test]
fn pruning_leaves_a_snapshot_that_a_rollback_holds() {
    let tmp = tempfile::tempdir().unwrap();
    drop_a_recorded_change(tmp.path(), at(SAMPLE));
    let root = tmp.path().join("snaps");
    let Claim::Free(held) = try_claim(&root.join("20261113T142530Z"), true).unwrap() else {
        panic!("a finished snapshot is free");
    };

    let pruned = prune(&root, at(SAMPLE + 86_400), Duration::ZERO);
    drop(held);

    assert_eq!(pruned.unwrap(), 0);
    assert!(root.join("20261113T142530Z").is_dir());
}

#[test]
fn a_closed_session_is_rolled_back_and_pruned_as_usual() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let (_target, open) = finished_and_open_snapshot(tmp.path(), &root);
    drop(open);

    assert_eq!(rollback(&root, None).unwrap().snapshot, "20261113T142630Z");
    assert_eq!(
        prune(&root, at(SAMPLE + 86_400), Duration::ZERO).unwrap(),
        2
    );
}

/// A finished snapshot at [`SAMPLE`] and, a minute later, one whose sync was
/// killed before its first write.
fn finished_and_empty_snapshot(base: &Path) -> (PathBuf, PathBuf) {
    let target = drop_a_recorded_change(base, at(SAMPLE));
    let root = base.join("snaps");
    let empty = root.join("20261113T142630Z");
    std::fs::create_dir(&empty).unwrap();
    std::fs::write(empty.join(MANIFEST_FILE), "").unwrap();
    (target, root)
}

#[test]
fn rollback_passes_over_an_empty_snapshot_and_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let (target, root) = finished_and_empty_snapshot(tmp.path());

    let report = rollback(&root, None).unwrap();

    assert_eq!(report.snapshot, "20261113T142530Z");
    assert_eq!(report.skipped_empty, ["20261113T142630Z"]);
    assert_eq!(std::fs::read(&target).unwrap(), b"before");
}

#[test]
fn rollback_does_not_pass_over_an_unreadable_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let (target, root) = finished_and_empty_snapshot(tmp.path());
    std::fs::write(
        root.join("20261113T142630Z").join(MANIFEST_FILE),
        "not a manifest line\n",
    )
    .unwrap();

    let err = rollback(&root, None).unwrap_err();

    assert!(err.to_string().contains("20261113T142630Z"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"after");
}

#[test]
fn rollback_with_only_empty_snapshots_says_there_is_nothing_to_undo() {
    let tmp = tempfile::tempdir().unwrap();
    let (_target, root) = finished_and_empty_snapshot(tmp.path());
    std::fs::remove_dir_all(root.join("20261113T142530Z")).unwrap();

    let err = rollback(&root, None).unwrap_err();

    assert!(err.to_string().contains("nothing to undo"), "{err}");
}

/// As for a finished sync: a process being started shares the claim's file,
/// and a duplicated handle stands in for it.
#[test]
fn a_released_claim_frees_its_lock_though_a_new_process_still_shares_it() {
    let tmp = tempfile::tempdir().unwrap();
    drop_a_recorded_change(tmp.path(), at(SAMPLE));
    let root = tmp.path().join("snaps");
    let Claim::Free(Some(claim)) = try_claim(&root.join("20261113T142530Z"), true).unwrap() else {
        panic!("a finished snapshot is free and can be locked");
    };
    let shared = claim.manifest.try_clone().unwrap();

    drop(claim);

    assert_eq!(
        prune(&root, at(SAMPLE + 86_400), Duration::ZERO).unwrap(),
        1
    );
    drop(shared);
}
