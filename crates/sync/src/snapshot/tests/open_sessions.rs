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

    assert_eq!(report.unwrap().snapshot, "20261113T142530Z");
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
