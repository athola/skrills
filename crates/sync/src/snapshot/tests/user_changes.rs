//! Paths changed after the sync, kept unless the rollback is forced.

use super::*;

#[test]
fn rollback_leaves_a_created_directory_the_user_added_files_to() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    sync_creating_directories(tmp.path(), &root);
    let new_dir = tmp.path().join("new");
    std::fs::write(new_dir.join("mine.txt"), b"keep").unwrap();

    let report = rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(new_dir.join("mine.txt")).unwrap(), b"keep");
    assert!(!new_dir.join("deeper").exists());
    assert_eq!(report.dirs_removed, 1);
    assert_eq!(report.left_in_place, [new_dir]);
}

#[test]
fn rollback_skips_a_file_the_user_edited_after_the_sync_and_reports_it() {
    let tmp = tempfile::tempdir().unwrap();
    let target = drop_a_recorded_change(tmp.path(), at(SAMPLE));
    std::fs::write(&target, b"user edit").unwrap();

    let report = rollback(&tmp.path().join("snaps"), None).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"user edit");
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&target));
    assert_eq!(report.restored, 0);
}

#[test]
fn rollback_keeps_a_directory_the_user_put_where_the_sync_removed_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("asset");
    std::fs::write(&path, b"was a file").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&path).unwrap();
    drop(session);
    std::fs::create_dir(&path).unwrap();

    let report = rollback(&root, None).unwrap();
    assert!(path.is_dir());
    assert_eq!(report.changed_since_sync, [path]);
}

#[test]
fn force_rollback_restores_a_file_the_user_edited_after_the_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let target = drop_a_recorded_change(tmp.path(), at(SAMPLE));
    std::fs::write(&target, b"user edit").unwrap();

    let report = force_rollback(&tmp.path().join("snaps"), None).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"before");
    assert!(report.changed_since_sync.is_empty());
    assert_eq!(report.restored, 1);
}

#[test]
fn rollback_skips_a_file_the_user_deleted_after_the_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let target = drop_a_recorded_change(tmp.path(), at(SAMPLE));
    std::fs::remove_file(&target).unwrap();

    let report = rollback(&tmp.path().join("snaps"), None).unwrap();
    assert!(!target.exists(), "the user's deletion stands");
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&target));
}

#[test]
fn rollback_keeps_a_created_file_the_user_edited_after_the_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let created = tmp.path().join("made.md");
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&created, b"by sync").unwrap();
    drop(session);
    std::fs::write(&created, b"now mine").unwrap();

    let report = rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&created).unwrap(), b"now mine");
    assert_eq!(report.removed, 0);
    assert_eq!(report.changed_since_sync, [created]);
}

/// A manifest entry for `target` with prior bytes `old` and no
/// after-line, as a sync leaves it when recording the after-state failed.
fn entry_without_an_after_line(root: &Path, target: &Path) {
    let dir = snapshot_with_manifest(
        root,
        &format!(
            "{{\"path\":{},\"prior\":\"file\",\"prior_hash\":\"{}\"}}\n",
            serde_json::to_string(target.to_str().unwrap()).unwrap(),
            hash_content(b"old")
        ),
    );
    std::fs::write(dir.join(BLOB_DIR).join(hash_content(b"old")), b"old").unwrap();
}

#[test]
fn rollback_keeps_an_edit_to_a_path_whose_after_line_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("t");
    std::fs::write(&target, b"edited by anyone").unwrap();
    let root = tmp.path().join("snaps");
    entry_without_an_after_line(&root, &target);

    let report = rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"edited by anyone");
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&target));

    force_rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
}

#[test]
fn rollback_does_not_report_a_path_without_an_after_line_that_holds_its_prior_bytes() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("t");
    std::fs::write(&target, b"old").unwrap();
    let root = tmp.path().join("snaps");
    entry_without_an_after_line(&root, &target);

    let report = rollback(&root, None).unwrap();
    assert!(report.changed_since_sync.is_empty(), "{report:?}");
    assert_eq!(std::fs::read(&target).unwrap(), b"old");
}

#[cfg(unix)]
#[test]
fn force_rollback_replaces_a_link_at_the_path_instead_of_writing_through_it() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("settings.json");
    std::fs::write(&config, b"{\"token\":1}").unwrap();
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o600)).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&config, b"{}").unwrap();
    drop(session);
    let dotfiles = tmp.path().join("dotfiles-settings.json");
    std::fs::write(&dotfiles, b"dotfiles").unwrap();
    std::fs::set_permissions(&dotfiles, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::remove_file(&config).unwrap();
    std::os::unix::fs::symlink(&dotfiles, &config).unwrap();

    force_rollback(&root, None).unwrap();

    let mode = |p: &Path| std::fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(std::fs::read(&dotfiles).unwrap(), b"dotfiles");
    assert_eq!(mode(&dotfiles), 0o644);
    assert!(std::fs::symlink_metadata(&config).unwrap().is_file());
    assert_eq!(std::fs::read(&config).unwrap(), b"{\"token\":1}");
    assert_eq!(mode(&config), 0o600);
}

#[cfg(unix)]
#[test]
fn a_link_entry_without_an_after_line_is_checked_against_its_prior_target() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("l");
    let root = tmp.path().join("snaps");
    snapshot_with_manifest(
        &root,
        &format!(
            "{{\"path\":{},\"prior\":\"file\",\"kind\":\"symlink\",\"link_target\":\"there\"}}\n",
            serde_json::to_string(link.to_str().unwrap()).unwrap()
        ),
    );

    let report = rollback(&root, None).unwrap();
    assert_eq!(report.changed_since_sync, std::slice::from_ref(&link));
    assert!(std::fs::symlink_metadata(&link).is_err());

    force_rollback(&root, None).unwrap();
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("there"));

    let report = rollback(&root, None).unwrap();
    assert!(report.changed_since_sync.is_empty(), "{report:?}");
    assert_eq!(report.restored, 1);
}
