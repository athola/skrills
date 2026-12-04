//! Choosing the snapshot to roll back, and older snapshots.

use super::*;

#[test]
fn rollback_picks_the_newest_snapshot_and_can_pick_an_older_one_by_name() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("t.txt");
    let root = tmp.path().join("snaps");
    std::fs::write(&target, b"v1").unwrap();
    let first = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&target, b"v2").unwrap();
    drop(first);
    let second = begin_at(&root, at(SAMPLE + 60)).unwrap();
    write_file(&target, b"v3").unwrap();
    drop(second);

    let newest = rollback(&root, None).unwrap();
    assert_eq!(newest.snapshot, "20261113T142630Z");
    assert_eq!(std::fs::read(&target).unwrap(), b"v2");
    rollback(&root, Some("20261113T142530Z")).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"v1");
}

/// Two syncs a minute apart: the first writes `older-only.txt` and
/// `shared.txt`, the second writes `shared.txt` again. Returns the
/// snapshot root, the older snapshot's name and both paths.
fn two_syncs(base: &Path) -> (PathBuf, &'static str, PathBuf, PathBuf) {
    let root = base.join("snaps");
    let (older_only, shared) = (base.join("older-only.txt"), base.join("shared.txt"));
    std::fs::write(&older_only, b"o1").unwrap();
    std::fs::write(&shared, b"v1").unwrap();
    let first = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&older_only, b"o2").unwrap();
    write_file(&shared, b"v2").unwrap();
    drop(first);
    let second = begin_at(&root, at(SAMPLE + 60)).unwrap();
    write_file(&shared, b"v3").unwrap();
    drop(second);
    (root, "20261113T142530Z", older_only, shared)
}

#[test]
fn rollback_of_an_older_snapshot_restores_what_a_newer_sync_rewrote() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, older, older_only, shared) = two_syncs(tmp.path());

    let report = rollback(&root, Some(older)).unwrap();
    assert!(report.changed_since_sync.is_empty(), "{report:?}");
    assert_eq!(std::fs::read(&shared).unwrap(), b"v1");
    assert_eq!(std::fs::read(&older_only).unwrap(), b"o1");
    assert_eq!(report.restored, 2);
}

#[test]
fn rollback_of_an_older_snapshot_keeps_an_edit_made_after_the_newer_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, older, _, shared) = two_syncs(tmp.path());
    std::fs::write(&shared, b"user edit").unwrap();

    let report = rollback(&root, Some(older)).unwrap();
    assert_eq!(std::fs::read(&shared).unwrap(), b"user edit");
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&shared));

    force_rollback(&root, Some(older)).unwrap();
    assert_eq!(std::fs::read(&shared).unwrap(), b"v1");
}

#[test]
fn rollback_of_an_older_snapshot_checks_a_path_no_newer_sync_touched_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, older, older_only, _) = two_syncs(tmp.path());
    std::fs::write(&older_only, b"user edit").unwrap();

    let report = rollback(&root, Some(older)).unwrap();
    assert_eq!(std::fs::read(&older_only).unwrap(), b"user edit");
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&older_only));
}

#[test]
fn rollback_of_an_older_snapshot_skips_an_unreadable_newer_manifest() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, older, _, shared) = two_syncs(tmp.path());
    std::fs::write(
        root.join("20261113T142630Z").join(MANIFEST_FILE),
        b"not json\n",
    )
    .unwrap();

    let report = rollback(&root, Some(older)).unwrap();
    assert_eq!(std::fs::read(&shared).unwrap(), b"v3");
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&shared));
}

#[test]
fn rollback_names_the_snapshot_it_could_not_find() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    drop_a_recorded_change(tmp.path(), at(SAMPLE));
    let err = rollback(&root, Some("20000101T000000Z")).unwrap_err();
    assert!(err
        .to_string()
        .contains("no snapshot named 20000101T000000Z"));
}

#[test]
fn rollback_with_no_snapshots_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let err = rollback(&tmp.path().join("snaps"), None).unwrap_err();
    assert!(err.to_string().contains("no snapshots in"));
}
