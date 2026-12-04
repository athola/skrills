//! Manifest and saved-content checks that refuse a rollback up front.

use super::*;

#[test]
fn rollback_refuses_a_symlink_entry_without_a_target() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let line = format!(
        "{{\"path\":{},\"prior\":\"file\",\"kind\":\"symlink\"}}\n",
        serde_json::to_string(tmp.path().join("l").to_str().unwrap()).unwrap()
    );
    snapshot_with_manifest(&root, &line);
    let err = rollback(&root, None).unwrap_err();
    assert!(err.to_string().contains("no link target"), "{err}");
}

#[test]
fn manifest_after_line_for_an_unrecorded_path_is_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = format!(
        "{}{{\"path\":\"/tmp/other\",\"after\":\"absent\"}}\n",
        absent_line("/tmp/a")
    );
    let dir = snapshot_with_manifest(tmp.path(), &manifest);
    let entries = read_manifest(&dir).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].after, None);
}

#[test]
fn manifest_line_without_a_kind_reads_as_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = snapshot_with_manifest(tmp.path(), &absent_line("/tmp/a"));
    assert_eq!(read_manifest(&dir).unwrap()[0].kind, Kind::File);
}

fn absent_line(path: &str) -> String {
    format!(
        "{{\"path\":{},\"prior\":\"absent\"}}\n",
        serde_json::to_string(path).unwrap()
    )
}

#[test]
fn rollback_refuses_a_manifest_path_that_escapes_with_parent_components() {
    let tmp = tempfile::tempdir().unwrap();
    let victim = tmp.path().join("victim.txt");
    std::fs::write(&victim, b"not part of any sync").unwrap();
    let escaping = format!("{}/work/../victim.txt", tmp.path().display());
    let root = tmp.path().join("snaps");
    snapshot_with_manifest(&root, &absent_line(&escaping));

    let err = rollback(&root, None).unwrap_err();
    assert!(err.to_string().contains("contains `..`"), "{err}");
    assert!(victim.exists());
}

#[test]
fn rollback_refuses_a_relative_manifest_path() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    snapshot_with_manifest(&root, &absent_line("relative/file.txt"));
    let err = rollback(&root, None).unwrap_err();
    assert!(err.to_string().contains("not absolute"), "{err}");
}

#[test]
fn rollback_changes_nothing_when_any_entry_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let created = tmp.path().join("created.txt");
    std::fs::write(&created, b"made by sync").unwrap();
    let manifest = format!(
        "{}{}",
        absent_line(created.to_str().unwrap()),
        absent_line("relative")
    );
    let root = tmp.path().join("snaps");
    snapshot_with_manifest(&root, &manifest);

    assert!(rollback(&root, None).is_err());
    assert!(
        created.exists(),
        "the valid entry must not have been applied"
    );
}

#[test]
fn rollback_refuses_a_file_entry_without_a_valid_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let target = tmp.path().join("t");
    for hash in [
        String::new(),
        "../../etc/passwd".to_string(),
        "ABCDEF".repeat(11)[..64].to_string(),
    ] {
        let line = format!(
            "{{\"path\":{},\"prior\":\"file\",\"prior_hash\":{}}}\n",
            serde_json::to_string(target.to_str().unwrap()).unwrap(),
            serde_json::to_string(&hash).unwrap()
        );
        snapshot_with_manifest(&root, &line);
        let err = rollback(&root, None).unwrap_err();
        assert!(
            err.to_string().contains("no valid prior hash"),
            "{hash}: {err}"
        );
    }
}

#[test]
fn rollback_refuses_a_file_entry_with_no_hash_field() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let line = format!(
        "{{\"path\":{},\"prior\":\"file\"}}\n",
        serde_json::to_string(tmp.path().join("t").to_str().unwrap()).unwrap()
    );
    snapshot_with_manifest(&root, &line);
    assert!(rollback(&root, None).is_err());
}

#[test]
fn rollback_refuses_when_the_saved_content_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let line = format!(
        "{{\"path\":{},\"prior\":\"file\",\"prior_hash\":\"{}\"}}\n",
        serde_json::to_string(tmp.path().join("t").to_str().unwrap()).unwrap(),
        hash_content(b"gone")
    );
    snapshot_with_manifest(&root, &line);
    let err = rollback(&root, None).unwrap_err();
    assert!(
        err.to_string().contains("missing the saved content"),
        "{err}"
    );
}

#[test]
fn rollback_refuses_saved_content_that_no_longer_matches_its_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let target = drop_a_recorded_change(tmp.path(), at(SAMPLE));
    let root = tmp.path().join("snaps");
    let blob = root
        .join("20261113T142530Z")
        .join(BLOB_DIR)
        .join(hash_content(b"before"));
    std::fs::write(&blob, b"tampered").unwrap();

    let err = rollback(&root, None).unwrap_err();
    assert!(err.to_string().contains("corrupt"), "{err}");
    assert_eq!(std::fs::read(&target).unwrap(), b"after");
}

#[test]
fn manifest_with_a_cut_short_final_line_is_still_usable() {
    let tmp = tempfile::tempdir().unwrap();
    let created = tmp.path().join("created.txt");
    std::fs::write(&created, b"x").unwrap();
    let manifest = format!(
        "{}{{\"path\":\"/tmp/cut",
        absent_line(created.to_str().unwrap())
    );
    let root = tmp.path().join("snaps");
    let dir = snapshot_with_manifest(&root, &manifest);

    assert_eq!(read_manifest(&dir).unwrap().len(), 1);
    // Forced: the entry has no after-line, so a plain rollback would keep
    // the file as changed since the sync.
    assert_eq!(force_rollback(&root, None).unwrap().removed, 1);
}

#[test]
fn manifest_with_a_bad_line_in_the_middle_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = format!(
        "{}not json\n{}",
        absent_line("/tmp/a"),
        absent_line("/tmp/b")
    );
    let dir = snapshot_with_manifest(tmp.path(), &manifest);
    let err = read_manifest(&dir).unwrap_err();
    assert!(err.to_string().contains("line 2"), "{err}");
}

#[test]
fn manifest_with_a_bad_but_terminated_final_line_is_an_error() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = format!("{}not json\n", absent_line("/tmp/a"));
    let dir = snapshot_with_manifest(tmp.path(), &manifest);
    assert!(read_manifest(&dir).is_err());
}

#[test]
fn manifest_blank_lines_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = format!("\n{}\n", absent_line("/tmp/a"));
    let dir = snapshot_with_manifest(tmp.path(), &manifest);
    assert_eq!(read_manifest(&dir).unwrap().len(), 1);
}

#[test]
fn manifest_entries_carry_path_prior_state_and_prior_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let target = drop_a_recorded_change(tmp.path(), at(SAMPLE));
    let dir = tmp.path().join("snaps").join("20261113T142530Z");
    let text = std::fs::read_to_string(dir.join(MANIFEST_FILE)).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(line["path"], target.to_str().unwrap());
    assert_eq!(line["prior"], "file");
    assert_eq!(line["prior_hash"], hash_content(b"before"));
}

/// Three files rewritten by one sync, in the order `a`, `b`, `c`.
fn sync_rewriting_three_files(base: &Path, root: &Path) -> [PathBuf; 3] {
    let paths = ["a", "b", "c"].map(|name| base.join(name));
    for (path, name) in paths.iter().zip(["a", "b", "c"]) {
        std::fs::write(path, format!("{name} before")).unwrap();
    }
    let session = begin_at(root, at(SAMPLE)).unwrap();
    for path in &paths {
        write_file(path, b"after").unwrap();
    }
    drop(session);
    paths
}

/// Replaces `path` with a directory holding a file of the user's.
fn replace_with_a_full_directory(path: &Path) {
    std::fs::remove_file(path).unwrap();
    std::fs::create_dir(path).unwrap();
    std::fs::write(path.join("users-own.txt"), b"keep").unwrap();
}

#[test]
fn rollback_that_fails_partway_says_which_paths_it_already_restored() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let [a, b, c] = sync_rewriting_three_files(tmp.path(), &root);
    replace_with_a_full_directory(&b);

    let report = force_rollback(&root, None).unwrap();

    assert_eq!(report.restored, 2, "{report:?}");
    assert_eq!(std::fs::read(&a).unwrap(), b"a before");
    assert_eq!(std::fs::read(&c).unwrap(), b"c before");
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(report.failed[0].0, b);
    assert!(report.failed[0].1.contains("not empty"), "{report:?}");
    assert_eq!(std::fs::read(b.join("users-own.txt")).unwrap(), b"keep");
}

#[test]
fn rollback_with_a_corrupt_saved_file_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let paths = sync_rewriting_three_files(tmp.path(), &root);
    let blob = root
        .join("20261113T142530Z")
        .join(BLOB_DIR)
        .join(hash_content(b"b before"));
    std::fs::write(&blob, b"tampered").unwrap();

    let err = rollback(&root, None).unwrap_err();

    assert!(err.to_string().contains("corrupt"), "{err}");
    assert!(
        err.to_string().contains(paths[1].to_str().unwrap()),
        "{err}"
    );
    for path in &paths {
        assert_eq!(std::fs::read(path).unwrap(), b"after", "{}", path.display());
    }
}

#[test]
fn rollback_rerun_after_a_partial_failure_does_not_call_restored_paths_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    let [a, b, c] = sync_rewriting_three_files(tmp.path(), &root);
    replace_with_a_full_directory(&b);
    force_rollback(&root, None).unwrap();

    let report = rollback(&root, None).unwrap();

    assert!(!report.changed_since_sync.contains(&a), "{report:?}");
    assert!(!report.changed_since_sync.contains(&c), "{report:?}");
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&b));
}

#[test]
fn rollback_refuses_a_link_or_special_entry_recorded_as_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    for kind in ["symlink", "special"] {
        let line = format!(
            "{{\"path\":{},\"prior\":\"absent\",\"kind\":\"{kind}\",\"link_target\":\"x\"}}\n",
            serde_json::to_string(tmp.path().join("l").to_str().unwrap()).unwrap()
        );
        snapshot_with_manifest(&root, &line);
        let err = rollback(&root, None).unwrap_err();
        assert!(
            err.to_string().contains("recorded as absent"),
            "{kind}: {err}"
        );
    }
}
