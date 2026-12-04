use super::*;
use crate::adapters::utils::{remove_tree, write_file};
use skrills_test_utils::{env_guard, set_env_var};

mod directories_and_links;
mod lifecycle;
mod manifest_checks;
mod names;
mod older_snapshots;
mod open_sessions;
mod restores;
mod user_changes;

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(seconds)
}

/// 2026-11-13 14:25:30 UTC.
const SAMPLE: u64 = 1_794_579_930;

fn drop_a_recorded_change(root: &Path, now: SystemTime) -> PathBuf {
    let target = root.join("work").join("target.txt");
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::write(&target, b"before").unwrap();
    let session = begin_at(&root.join("snaps"), now).unwrap();
    write_file(&target, b"after").unwrap();
    drop(session);
    target
}

/// Writes `new/deeper/made.md` below `base` in a recorded sync, so the
/// sync creates two directories.
fn sync_creating_directories(base: &Path, root: &Path) -> PathBuf {
    let made = base.join("new").join("deeper").join("made.md");
    let session = begin_at(root, at(SAMPLE)).unwrap();
    write_file(&made, b"fresh").unwrap();
    drop(session);
    made
}

fn snapshot_with_manifest(root: &Path, lines: &str) -> PathBuf {
    let dir = root.join("20261113T142530Z");
    std::fs::create_dir_all(dir.join(BLOB_DIR)).unwrap();
    std::fs::write(dir.join(MANIFEST_FILE), lines).unwrap();
    dir
}
