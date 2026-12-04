//! Rollback of files a sync wrote, removed or replaced.

use super::*;

#[test]
fn remove_recorded_tree_is_undone_by_rollback() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("skills").join("old-skill");
    std::fs::create_dir_all(tree.join("references")).unwrap();
    std::fs::write(tree.join("SKILL.md"), b"body").unwrap();
    std::fs::write(tree.join("references/notes.md"), b"notes").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();

    remove_recorded_tree(&tree).unwrap();
    drop(session);
    assert!(!tree.exists());
    rollback(&root, None).unwrap();

    assert_eq!(std::fs::read(tree.join("SKILL.md")).unwrap(), b"body");
    assert_eq!(
        std::fs::read(tree.join("references/notes.md")).unwrap(),
        b"notes"
    );
}

#[test]
fn rollback_restores_prior_bytes_of_a_file_a_sync_overwrote() {
    let tmp = tempfile::tempdir().unwrap();
    let target = drop_a_recorded_change(tmp.path(), at(SAMPLE));
    assert_eq!(std::fs::read(&target).unwrap(), b"after");

    let report = rollback(&tmp.path().join("snaps"), None).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"before");
    assert_eq!(report.snapshot, "20261113T142530Z");
    assert_eq!((report.restored, report.removed), (1, 0));
}

#[cfg(unix)]
#[test]
fn rollback_restores_the_prior_mode() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("run.sh");
    std::fs::write(&target, b"#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o750)).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&target, b"changed").unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    drop(session);

    rollback(&root, None).unwrap();
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o750);
}

#[test]
fn rollback_deletes_a_file_the_sync_created() {
    let tmp = tempfile::tempdir().unwrap();
    let created = tmp.path().join("new").join("made-by-sync.md");
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&created, b"fresh").unwrap();
    drop(session);
    assert!(created.exists());

    let report = rollback(&root, None).unwrap();
    assert!(!created.exists());
    assert_eq!((report.restored, report.removed), (0, 1));
}

#[cfg(unix)]
#[test]
fn rollback_skips_a_special_file_and_reports_it() {
    let tmp = tempfile::tempdir().unwrap();
    let socket = tmp.path().join("s.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&socket).unwrap();
    drop(session);
    drop(listener);

    let report = rollback(&root, None).unwrap();
    assert_eq!(report.not_restorable, std::slice::from_ref(&socket));
    assert_eq!(report.restored, 0);
    assert!(!socket.exists());
}

#[test]
fn rollback_restores_a_file_the_sync_wrote_then_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("t.txt");
    std::fs::write(&target, b"before").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&target, b"interim").unwrap();
    crate::adapters::utils::remove_file(&target).unwrap();
    drop(session);

    let report = rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&target).unwrap(), b"before");
    assert!(report.changed_since_sync.is_empty());
}

#[test]
fn rollback_restores_the_previous_backup_and_the_config() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("settings.json");
    let backup = tmp.path().join("settings.json.skrills-bak");
    std::fs::write(&config, b"v2").unwrap();
    std::fs::write(&backup, b"v1").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::write_config(&config, b"v3", false).unwrap();
    drop(session);
    assert_eq!(std::fs::read(&backup).unwrap(), b"v2");

    rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&config).unwrap(), b"v2");
    assert_eq!(std::fs::read(&backup).unwrap(), b"v1");
}

#[test]
fn rollback_removes_a_backup_the_sync_created() {
    let tmp = tempfile::tempdir().unwrap();
    let config = tmp.path().join("settings.json");
    let backup = tmp.path().join("settings.json.skrills-bak");
    std::fs::write(&config, b"v1").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::write_config(&config, b"v2", false).unwrap();
    drop(session);

    rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&config).unwrap(), b"v1");
    assert!(!backup.exists());
}

#[test]
fn rollback_brings_back_every_file_of_a_removed_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("skill");
    std::fs::create_dir_all(tree.join("refs")).unwrap();
    std::fs::write(tree.join("SKILL.md"), b"skill").unwrap();
    std::fs::write(tree.join("refs").join("a.md"), b"ref").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    remove_tree(&tree).unwrap();
    drop(session);
    assert!(!tree.exists());

    rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(tree.join("SKILL.md")).unwrap(), b"skill");
    assert_eq!(
        std::fs::read(tree.join("refs").join("a.md")).unwrap(),
        b"ref"
    );
}

#[test]
fn rollback_skips_a_created_file_that_is_already_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("made");
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&path, b"x").unwrap();
    drop(session);
    std::fs::remove_file(&path).unwrap();

    assert_eq!(rollback(&root, None).unwrap().removed, 0);
}
