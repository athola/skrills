//! Pre-sync snapshots under `~/.skrills/snapshots/<timestamp>/`, and the
//! rollback that restores them.
//!
//! A snapshot keeps only what a sync touched: a JSON-lines manifest with one
//! [`Entry`] per path, and the prior bytes of each existing file under
//! `blobs/`, named by their SHA-256 so identical files are stored once. Which
//! paths get recorded, and when, is [`crate::write_session`]'s job; this
//! module names, lists, prunes and restores the directories it leaves behind.
//!
//! The directory name is the UTC start time as `YYYYMMDDTHHMMSSZ`, with `-N`
//! appended when two syncs start in the same second. Names give the start
//! time only to the second; [`list`] orders a second's snapshots by `N`, so
//! `-10` counts as newer than `-2`. Retention reads the age from the name
//! rather than the filesystem, so copying or restoring a snapshot directory cannot make it
//! look new. A directory whose name does not parse is not ours and is never
//! listed, rolled back or pruned.

use crate::adapters::utils::{hash_content, remove_dir, remove_file, replace_file_unrecorded};
use crate::write_session::{is_active, WriteSession};
use crate::Result;
use anyhow::{anyhow, bail, Context};
use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

mod names;
mod restore;

pub(crate) use names::civil;
pub use names::display_time;
use names::{format_name, parse_name};
pub(crate) use restore::read_manifest;
pub use restore::{force_rollback, rollback};
use restore::{try_claim, Claim};

/// Manifest file name inside a snapshot directory.
pub(crate) const MANIFEST_FILE: &str = "manifest.jsonl";
/// Directory of prior file contents inside a snapshot directory.
pub(crate) const BLOB_DIR: &str = "blobs";

/// Environment variable holding how many days a snapshot is kept.
pub const RETENTION_ENV: &str = "SKRILLS_SNAPSHOT_RETENTION_DAYS";
const DEFAULT_RETENTION_DAYS: u64 = 30;
const SECONDS_PER_DAY: u64 = 86_400;

/// What a path held before the sync touched it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Prior {
    /// Something existed. For [`Kind::File`] its bytes are in
    /// `blobs/<prior_hash>`; a link keeps only its target and a special file
    /// nothing.
    File,
    /// Nothing. Rollback deletes the file the sync created.
    Absent,
}

/// One line of a snapshot manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// Absolute path of the file the sync changed.
    pub path: PathBuf,
    /// What the path held before.
    pub prior: Prior,
    /// SHA-256 (lowercase hex) of the prior bytes, also their blob name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prior_hash: Option<String>,
    /// Unix permission bits of the prior file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    /// What sort of filesystem object the path is. Manifests written before
    /// directories were recorded have no `kind`, and every line in them is a
    /// file.
    #[serde(default, skip_serializing_if = "Kind::is_file")]
    pub kind: Kind,
    /// Where a [`Kind::Symlink`] pointed, exactly as the link held it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_target: Option<PathBuf>,
    /// What the sync left at the path, from the last after-line for it.
    /// `None` when the manifest has none: the write failed, or recording its
    /// result did. Unless a later snapshot says what skrills left there, such
    /// a path is restored only while it still holds its prior state, and is
    /// otherwise kept as changed since the sync.
    #[serde(skip)]
    pub after: Option<After>,
}

/// What a path held once the sync was done with it. Rollback compares this
/// with the path today, so an edit made after the sync is not overwritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum After {
    /// A regular file with this SHA-256 (lowercase hex).
    File(String),
    /// Nothing: the sync removed the path.
    Absent,
    /// A directory the sync made where it had removed something else.
    Dir,
}

/// A manifest line appended once a recorded change completes. A path may
/// get several; the last one describes the end of the sync.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct AfterLine {
    pub(crate) path: PathBuf,
    pub(crate) after: After,
}

/// Either kind of manifest line. An entry always has `prior` and an
/// after-line never does, which is what tells them apart.
#[derive(Deserialize)]
#[serde(untagged)]
enum ManifestLine {
    Entry(Entry),
    After(AfterLine),
}

/// The sort of filesystem object an [`Entry`] describes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// A regular file.
    #[default]
    File,
    /// A directory the sync created. Rollback removes it once it is empty.
    Dir,
    /// A symbolic link, kept as its target in [`Entry::link_target`] and
    /// never followed: the file it points to is not the link's own content.
    Symlink,
    /// A fifo, socket or device. Nothing of it can be kept, so rollback
    /// cannot recreate it and says so.
    Special,
}

impl Kind {
    fn is_file(&self) -> bool {
        *self == Kind::File
    }
}

/// A snapshot as `sync-rollback --list` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotInfo {
    /// Directory name under the snapshot root.
    pub name: String,
    /// When the sync that took it started.
    pub taken_at: SystemTime,
    /// Paths recorded in it.
    pub entries: usize,
}

/// What a rollback did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RollbackReport {
    /// The snapshot restored.
    pub snapshot: String,
    /// Files whose prior bytes were written back.
    pub restored: usize,
    /// Files the sync created that were deleted.
    pub removed: usize,
    /// Directories the sync created that were removed.
    pub dirs_removed: usize,
    /// Directories the sync created that were kept because something other
    /// than the sync's own files is in them now, or no longer a directory.
    pub left_in_place: Vec<PathBuf>,
    /// Paths skipped because rollback cannot recreate what was there: a
    /// special file, or a symlink on a platform without Unix links.
    pub not_restorable: Vec<PathBuf>,
    /// Paths that hold neither what the sync left, nor what a later sync
    /// left, nor what was there before, so someone changed them since; they
    /// are kept as they are. [`force_rollback`] restores them too.
    pub changed_since_sync: Vec<PathBuf>,
    /// Paths rollback tried to restore and could not, each with the reason.
    /// Everything else in the report was done anyway.
    pub failed: Vec<(PathBuf, String)>,
    /// Newer snapshots passed over because their sync is still running, when
    /// no snapshot was named.
    pub skipped_in_use: Vec<String>,
    /// Newer snapshots passed over because their sync changed nothing before
    /// it was killed, when no snapshot was named.
    pub skipped_empty: Vec<String>,
}

/// `~/.skrills/snapshots`, or `None` when no home directory is known.
///
/// Home is resolved as [`crate::kill_switch_marker::marker_path`] does it: an
/// absolute `HOME` first, then the platform lookup.
pub fn default_root() -> Option<PathBuf> {
    skrills_home().map(|home| home.join("snapshots"))
}

/// `~/.skrills`, where snapshots and sync state both live.
pub(crate) fn skrills_home() -> Option<PathBuf> {
    #[cfg(unix)]
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        if home.is_absolute() {
            return Some(home.join(".skrills"));
        }
    }
    dirs::home_dir()
        .filter(|home| home.is_absolute())
        .map(|home| home.join(".skrills"))
}

/// How long a snapshot is kept: [`RETENTION_ENV`] days, 30 when unset.
pub fn retention() -> Duration {
    retention_from(std::env::var(RETENTION_ENV).ok().as_deref())
}

fn retention_from(setting: Option<&str>) -> Duration {
    let days = match setting.map(str::trim) {
        None | Some("") => DEFAULT_RETENTION_DAYS,
        Some(text) => text.parse().unwrap_or_else(|_| {
            tracing::warn!(
                value = text,
                "{RETENTION_ENV} is not a whole number of days; keeping snapshots {DEFAULT_RETENTION_DAYS} days"
            );
            DEFAULT_RETENTION_DAYS
        }),
    };
    Duration::from_secs(days.saturating_mul(SECONDS_PER_DAY))
}

/// Prunes expired snapshots under `root`, then starts recording into a new
/// one.
///
/// # Panics
///
/// Panics when a session is already installed on this thread; see
/// [`WriteSession::install`].
pub fn begin(root: &Path) -> std::io::Result<WriteSession> {
    begin_at(root, SystemTime::now())
}

fn begin_at(root: &Path, now: SystemTime) -> std::io::Result<WriteSession> {
    if !root.is_dir() {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(root)?;
    }
    if let Err(e) = prune(root, now, retention()) {
        tracing::warn!(path = %root.display(), error = %e, "Could not prune old snapshots");
    }
    let stem = format_name(now);
    let mut attempt = 0_u32;
    loop {
        let name = match attempt {
            0 => stem.clone(),
            n => format!("{stem}-{n}"),
        };
        match WriteSession::install(&root.join(name)) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => attempt += 1,
            other => return other,
        }
    }
}

/// [`begin`] at [`default_root`], or `None` after a warning when that is not
/// possible. A snapshot is a safety net, so failing to take one does not stop
/// the sync it was meant to protect.
pub fn begin_default() -> Option<WriteSession> {
    let Some(root) = default_root() else {
        tracing::warn!("No home directory; this sync will not be snapshotted");
        return None;
    };
    begin_or_warn(&root)
}

/// Removes the directory tree at `path`, recording every file in it into the
/// installed session first so [`rollback`] can bring the tree back.
///
/// For commands outside this crate that delete user files (`skrills prune`):
/// the sync crate's own write helpers are crate-private, and a raw
/// `std::fs::remove_dir_all` would leave nothing to roll back. Outside a
/// session it only removes the tree. Only files and links are recorded, so
/// rollback brings back each directory that held one, but not an empty
/// subdirectory.
pub fn remove_recorded_tree(path: &Path) -> std::io::Result<()> {
    crate::adapters::utils::remove_tree(path)
}

pub(crate) fn begin_or_warn(root: &Path) -> Option<WriteSession> {
    match begin(root) {
        Ok(session) => Some(session),
        Err(e) => {
            tracing::warn!(
                path = %root.display(),
                error = %e,
                "Could not start a snapshot; this sync will not be snapshotted"
            );
            None
        }
    }
}

/// Snapshots under `root`, newest first. A missing `root` holds none.
pub fn list(root: &Path) -> Result<Vec<SnapshotInfo>> {
    let reader = match std::fs::read_dir(root) {
        Ok(reader) => reader,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e).with_context(|| format!("Failed to read {}", root.display())),
    };
    let mut snapshots = Vec::new();
    for entry in reader {
        let entry = entry.with_context(|| format!("Failed to read {}", root.display()))?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(taken_at) = parse_name(&name) else {
            continue;
        };
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let entries = read_manifest(&entry.path()).map_or_else(
            |e| {
                tracing::warn!(snapshot = %name, error = %e, "Unreadable snapshot manifest");
                0
            },
            |entries| entries.len(),
        );
        snapshots.push(SnapshotInfo {
            name,
            taken_at,
            entries,
        });
    }
    snapshots.sort_by_key(|snapshot| {
        std::cmp::Reverse((snapshot.taken_at, same_second_index(&snapshot.name)))
    });
    Ok(snapshots)
}

/// The `N` of a `-N` name suffix, 0 without one, so `-10` counts as newer than `-2`.
fn same_second_index(name: &str) -> u64 {
    name.get(16..)
        .and_then(|suffix| suffix.strip_prefix('-'))
        .map_or(0, |n| n.parse().unwrap_or(u64::MAX))
}

/// Deletes snapshots under `root` taken more than `keep` before `now`, and
/// returns how many went. One whose sync is still running is kept, whatever
/// its age; one that cannot be deleted is logged and left.
pub fn prune(root: &Path, now: SystemTime, keep: Duration) -> Result<usize> {
    let mut pruned = 0;
    for snapshot in list(root)? {
        let age = now.duration_since(snapshot.taken_at).unwrap_or_default();
        if age <= keep {
            continue;
        }
        let dir = root.join(&snapshot.name);
        match try_claim(&dir, false) {
            // Released before the delete: Windows cannot remove an open file.
            Ok(Claim::Free(lock)) => drop(lock),
            Ok(Claim::InUse) => continue,
            Err(e) => {
                tracing::warn!(snapshot = %snapshot.name, error = %e, "Could not check an expired snapshot");
                continue;
            }
        }
        match crate::adapters::utils::remove_tree_unrecorded(&dir) {
            Ok(()) => pruned += 1,
            Err(e) => tracing::warn!(
                snapshot = %snapshot.name,
                error = %e,
                "Could not delete an expired snapshot"
            ),
        }
    }
    Ok(pruned)
}

/// Joins an already-active session instead of starting one; see
/// [`crate::orchestrator::SyncOrchestrator::sync`].
pub(crate) fn begin_unless_active(root: &Path) -> Option<WriteSession> {
    if is_active() {
        None
    } else {
        begin_or_warn(root)
    }
}

#[cfg(test)]
mod tests;
