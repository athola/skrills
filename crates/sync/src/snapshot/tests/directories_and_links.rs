//! Rollback of directories a sync created and links it replaced.

use super::*;

#[test]
fn rollback_removes_the_directories_the_sync_created() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    sync_creating_directories(tmp.path(), &root);

    let report = rollback(&root, None).unwrap();
    assert!(!tmp.path().join("new").exists());
    assert_eq!((report.removed, report.dirs_removed), (1, 2));
    assert!(report.left_in_place.is_empty());
}

/// A sync that only makes `new/deeper` below `base`, as an adapter
/// creating its target folders with nothing to write into them.
fn sync_creating_only_directories(base: &Path, root: &Path, now: SystemTime) {
    let session = begin_at(root, now).unwrap();
    crate::adapters::utils::create_dir_all(&base.join("new").join("deeper")).unwrap();
    drop(session);
}

#[test]
fn rollback_removes_the_directories_a_directories_only_sync_created() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    sync_creating_only_directories(tmp.path(), &root, at(SAMPLE));

    let report = rollback(&root, None).unwrap();
    assert!(!tmp.path().join("new").exists());
    assert_eq!(report.dirs_removed, 2);
}

#[test]
fn rerunning_a_directories_only_sync_leaves_no_second_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    sync_creating_only_directories(tmp.path(), &root, at(SAMPLE));
    sync_creating_only_directories(tmp.path(), &root, at(SAMPLE + 60));

    let names: Vec<String> = list(&root).unwrap().into_iter().map(|s| s.name).collect();
    assert_eq!(names, ["20261113T142530Z"]);
}

#[test]
fn rollback_skips_a_created_directory_that_is_already_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    sync_creating_directories(tmp.path(), &root);
    std::fs::remove_dir_all(tmp.path().join("new")).unwrap();

    let report = rollback(&root, None).unwrap();
    assert_eq!(report.dirs_removed, 0);
    assert!(report.left_in_place.is_empty());
}

#[test]
fn rollback_leaves_a_file_where_the_sync_had_created_a_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("snaps");
    sync_creating_directories(tmp.path(), &root);
    let new_dir = tmp.path().join("new");
    std::fs::remove_dir_all(&new_dir).unwrap();
    std::fs::write(&new_dir, b"user file").unwrap();

    let report = rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&new_dir).unwrap(), b"user file");
    assert_eq!(report.left_in_place, [new_dir]);
}

#[test]
fn rollback_keeps_a_directory_that_existed_before_the_sync() {
    let tmp = tempfile::tempdir().unwrap();
    let existing = tmp.path().join("existing");
    std::fs::create_dir(&existing).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(existing.join("made.md"), b"x").unwrap();
    drop(session);

    let report = rollback(&root, None).unwrap();
    assert!(existing.is_dir());
    assert_eq!(report.dirs_removed, 0);
}

#[cfg(unix)]
#[test]
fn rollback_recreates_a_symlink_the_sync_removed_with_its_exact_target() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("link");
    std::fs::write(tmp.path().join("target"), b"t").unwrap();
    std::os::unix::fs::symlink("target", &link).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&link).unwrap();
    drop(session);

    let report = rollback(&root, None).unwrap();
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("target"));
    assert_eq!(report.restored, 1);
}

#[cfg(unix)]
#[test]
fn rollback_replaces_a_file_that_took_a_symlinks_place() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink("elsewhere", &link).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&link).unwrap();
    write_file(&link, b"plain file").unwrap();
    drop(session);

    rollback(&root, None).unwrap();
    assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("elsewhere"));
}

#[cfg(unix)]
#[test]
fn rollback_restores_a_link_a_write_through_a_dangling_chain_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = (tmp.path().join("first"), tmp.path().join("second"));
    std::os::unix::fs::symlink("second", &first).unwrap();
    std::os::unix::fs::symlink("missing", &second).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&first, b"through").unwrap();
    drop(session);

    rollback(&root, None).unwrap();
    assert_eq!(std::fs::read_link(&first).unwrap(), Path::new("second"));
    assert_eq!(std::fs::read_link(&second).unwrap(), Path::new("missing"));
}

#[cfg(unix)]
#[test]
fn rollback_undoes_a_copy_through_a_link_to_a_dangling_link() {
    let tmp = tempfile::tempdir().unwrap();
    let (first, second) = (tmp.path().join("first"), tmp.path().join("second"));
    std::os::unix::fs::symlink("second", &first).unwrap();
    std::os::unix::fs::symlink("missing", &second).unwrap();
    let source = tmp.path().join("source.md");
    std::fs::write(&source, b"copied").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::copy(&source, &first).unwrap();
    drop(session);
    assert_eq!(
        std::fs::read(tmp.path().join("missing")).unwrap(),
        b"copied"
    );

    let report = rollback(&root, None).unwrap();
    assert!(report.changed_since_sync.is_empty(), "{report:?}");
    assert_eq!(std::fs::read_link(&first).unwrap(), Path::new("second"));
    assert_eq!(std::fs::read_link(&second).unwrap(), Path::new("missing"));
    assert!(std::fs::symlink_metadata(tmp.path().join("missing")).is_err());
}

#[cfg(unix)]
#[test]
fn rollback_refuses_to_replace_a_full_directory_with_a_symlink() {
    let tmp = tempfile::tempdir().unwrap();
    let link = tmp.path().join("link");
    std::os::unix::fs::symlink("elsewhere", &link).unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&link).unwrap();
    crate::adapters::utils::create_dir_all(&link).unwrap();
    drop(session);
    std::fs::write(link.join("users-own.txt"), b"keep").unwrap();

    let report = rollback(&root, None).unwrap();
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(report.failed[0].1.contains("not empty"), "{report:?}");
    assert!(link.join("users-own.txt").exists());
}

#[test]
fn rollback_restores_a_file_a_sync_replaced_with_a_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("asset");
    std::fs::write(&path, b"was a file").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&path).unwrap();
    write_file(path.join("inner.txt"), b"now a dir").unwrap();
    drop(session);

    rollback(&root, None).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"was a file");
}

#[test]
fn rollback_refuses_to_replace_a_directory_that_holds_other_files() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("asset");
    std::fs::write(&path, b"was a file").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&path).unwrap();
    crate::adapters::utils::create_dir_all(&path).unwrap();
    drop(session);
    std::fs::write(path.join("users-own.txt"), b"keep").unwrap();

    let report = rollback(&root, None).unwrap();
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert_eq!(report.failed[0].0, path);
    assert!(report.failed[0].1.contains("not empty"), "{report:?}");
    assert_eq!(std::fs::read(path.join("users-own.txt")).unwrap(), b"keep");
}

#[test]
fn rollback_leaves_a_directory_that_replaced_a_created_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("made");
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    write_file(&path, b"x").unwrap();
    drop(session);
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(&path).unwrap();

    let report = rollback(&root, None).unwrap();
    assert_eq!(report.removed, 0);
    assert!(path.is_dir());
}

#[test]
fn rollback_restores_a_file_the_sync_replaced_with_a_nested_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("asset");
    std::fs::write(&path, b"was a file").unwrap();
    let root = tmp.path().join("snaps");
    let session = begin_at(&root, at(SAMPLE)).unwrap();
    crate::adapters::utils::remove_file(&path).unwrap();
    write_file(path.join("sub").join("deeper").join("inner.txt"), b"x").unwrap();
    drop(session);

    let report = rollback(&root, None).unwrap();
    assert!(report.failed.is_empty(), "{report:?}");
    assert_eq!(std::fs::read(&path).unwrap(), b"was a file");
    assert_eq!(report.dirs_removed, 2, "{report:?}");
}
