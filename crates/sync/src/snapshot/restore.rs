//! Undoing a snapshot: claiming it, checking its manifest and saved contents, then restoring each path.

use super::*;

/// Restores `name`, or when `name` is `None` the newest snapshot that has
/// something to undo and whose sync has finished. A named snapshot whose sync
/// is still running is refused.
///
/// A sync killed before its first write leaves a snapshot without entries.
/// One is passed over like a snapshot in use, and both are listed in the
/// report. A manifest that cannot be read is an error, never passed over:
/// what that sync changed is unknown.
///
/// The manifest and saved contents are checked before the first file
/// changes: a path outside what a sync could have written (relative, or
/// containing `..`), an inconsistent entry, or saved content that is missing
/// or no longer matches its hash refuses the whole rollback instead of half
/// of it. A failure the check cannot foresee (an I/O error, or a directory
/// the user filled where a file was) stops only that entry: it is listed in
/// [`RollbackReport::failed`] and the rest is still restored.
///
/// Entries are undone newest first, so a path a sync replaced with a
/// directory, or the reverse, comes back in the order it was lost. The
/// directories a sync created under such a path are removed with it; the
/// other directories it created go last, deepest first, once the files in
/// them are gone, and one that still holds anything is left and reported.
///
/// A path that holds neither what the sync left there nor what it held
/// before was changed since, and is kept and listed in
/// [`RollbackReport::changed_since_sync`]. When an older snapshot is named,
/// a path a newer sync rewrote is checked against what the newest such sync
/// left as well, so skrills' own later changes are restored and only someone
/// else's are kept.
pub fn rollback(root: &Path, name: Option<&str>) -> Result<RollbackReport> {
    rollback_checked(root, name, false)
}

/// [`rollback`] that also restores paths changed since the sync, discarding
/// those changes.
pub fn force_rollback(root: &Path, name: Option<&str>) -> Result<RollbackReport> {
    rollback_checked(root, name, true)
}

fn rollback_checked(root: &Path, name: Option<&str>, force: bool) -> Result<RollbackReport> {
    let mut snapshots = list(root)?;
    // Held until the rollback is done, so pruning in another process leaves
    // this snapshot alone meanwhile.
    let Claimed {
        position,
        _lock,
        entries,
        skipped_in_use,
        skipped_empty,
    } = claim_snapshot(root, &snapshots, name)?;
    let left_by_later_syncs = later_after_states(root, &snapshots[..position]);
    let chosen = snapshots.swap_remove(position);
    let dir = root.join(&chosen.name);
    let blobs = entries
        .iter()
        .map(|entry| checked_blob(&dir, entry))
        .collect::<Result<Vec<_>>>()?;

    let mut report = RollbackReport {
        snapshot: chosen.name,
        restored: 0,
        removed: 0,
        dirs_removed: 0,
        left_in_place: Vec::new(),
        not_restorable: Vec::new(),
        changed_since_sync: Vec::new(),
        failed: Vec::new(),
        skipped_in_use,
        skipped_empty,
    };
    let mut created_dirs = Vec::new();
    for (entry, blob) in entries.iter().zip(&blobs).rev() {
        match entry.kind {
            Kind::Dir => {
                created_dirs.push(entry.path.as_path());
                continue;
            }
            Kind::Special => {
                tracing::warn!(path = %entry.path.display(), "Cannot recreate a special file");
                report.not_restorable.push(entry.path.clone());
                continue;
            }
            Kind::File | Kind::Symlink => {}
        }
        let left_by_skrills: Vec<&After> =
            [entry.after.as_ref(), left_by_later_syncs.get(&entry.path)]
                .into_iter()
                .flatten()
                .collect();
        let undone = undo_entry(
            entry,
            blob.as_deref(),
            &left_by_skrills,
            force,
            &mut created_dirs,
            &mut report,
        );
        if let Err(e) = undone {
            report.failed.push((entry.path.clone(), format!("{e:#}")));
        }
    }
    created_dirs.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for dir in created_dirs {
        match remove_created_dir(dir) {
            Ok(true) => report.dirs_removed += 1,
            Ok(false) if dir.symlink_metadata().is_ok() => {
                report.left_in_place.push(dir.to_path_buf());
            }
            Ok(false) => {}
            Err(e) => report.failed.push((dir.to_path_buf(), format!("{e:#}"))),
        }
    }
    Ok(report)
}

/// Whether a snapshot's sync is still running, as [`try_claim`] found it.
pub(super) enum Claim {
    /// Nobody is writing it. The lock is `None` when there is no manifest
    /// to lock or the filesystem has no locks.
    Free(Option<ClaimLock>),
    /// A running sync still holds its manifest, or (for an exclusive claim)
    /// a rollback is reading it.
    InUse,
}

/// A claim's lock on a manifest, released on drop.
pub(super) struct ClaimLock {
    pub(super) manifest: std::fs::File,
    dir: PathBuf,
}

impl Drop for ClaimLock {
    fn drop(&mut self) {
        crate::write_session::release_lock(&self.manifest, &self.dir);
    }
}

/// Locks the manifest in `dir`, which [`WriteSession`] holds exclusively for
/// its whole life. The OS releases that lock when the process ends, so a
/// sync that was killed leaves a snapshot that is free at once, and
/// snapshots written before the lock existed need no marker.
///
/// A rollback claims `shared`, because Windows locks are mandatory and an
/// exclusive lock would stop its own reads of the manifest; pruning claims
/// exclusively, so it also leaves alone a snapshot being rolled back.
pub(super) fn try_claim(dir: &Path, shared: bool) -> Result<Claim> {
    let path = dir.join(MANIFEST_FILE);
    let manifest = match std::fs::File::open(&path) {
        Ok(manifest) => manifest,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Claim::Free(None)),
        Err(e) => return Err(e).with_context(|| format!("Failed to open {}", path.display())),
    };
    let locked = if shared {
        manifest.try_lock_shared()
    } else {
        manifest.try_lock()
    };
    match locked {
        Ok(()) => Ok(Claim::Free(Some(ClaimLock {
            manifest,
            dir: dir.to_path_buf(),
        }))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(Claim::InUse),
        Err(std::fs::TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => {
            Ok(Claim::Free(None))
        }
        Err(std::fs::TryLockError::Error(e)) => {
            Err(e).with_context(|| format!("Failed to lock {}", path.display()))
        }
    }
}

/// The snapshot a rollback will undo, and the newer ones it passed over.
struct Claimed {
    /// Index in the list of snapshots.
    position: usize,
    _lock: Option<ClaimLock>,
    entries: Vec<Entry>,
    skipped_in_use: Vec<String>,
    skipped_empty: Vec<String>,
}

/// Claims `name`, or the newest snapshot whose sync has finished and changed
/// something.
fn claim_snapshot(root: &Path, snapshots: &[SnapshotInfo], name: Option<&str>) -> Result<Claimed> {
    if let Some(wanted) = name {
        let position = snapshots
            .iter()
            .position(|snapshot| snapshot.name == wanted)
            .ok_or_else(|| anyhow!("no snapshot named {wanted} in {}", root.display()))?;
        return match try_claim(&root.join(wanted), true)? {
            Claim::Free(lock) => Ok(Claimed {
                position,
                _lock: lock,
                entries: read_manifest(&root.join(wanted))?,
                skipped_in_use: Vec::new(),
                skipped_empty: Vec::new(),
            }),
            Claim::InUse => bail!(
                "snapshot {wanted} belongs to a sync that is still running; roll it back once that sync ends"
            ),
        };
    }
    if snapshots.is_empty() {
        bail!("no snapshots in {}", root.display());
    }
    let (mut skipped_in_use, mut skipped_empty) = (Vec::new(), Vec::new());
    for (position, snapshot) in snapshots.iter().enumerate() {
        let dir = root.join(&snapshot.name);
        let Claim::Free(lock) = try_claim(&dir, true)? else {
            skipped_in_use.push(snapshot.name.clone());
            continue;
        };
        let entries = read_manifest(&dir)?;
        if entries.is_empty() {
            skipped_empty.push(snapshot.name.clone());
            continue;
        }
        return Ok(Claimed {
            position,
            _lock: lock,
            entries,
            skipped_in_use,
            skipped_empty,
        });
    }
    let root = root.display();
    match (skipped_in_use.is_empty(), skipped_empty.is_empty()) {
        (true, _) => {
            bail!("nothing to undo: no sync with a snapshot in {root} changed anything")
        }
        (false, true) => bail!("every snapshot in {root} belongs to a sync that is still running"),
        (false, false) => bail!(
            "nothing to undo yet: every snapshot in {root} is empty or belongs to a sync that is still running"
        ),
    }
}

/// Puts one file or link entry back, or lists it as changed since the sync.
/// Counts go into `report`; an error is this entry's alone.
fn undo_entry(
    entry: &Entry,
    blob: Option<&Path>,
    left_by_skrills: &[&After],
    force: bool,
    created_dirs: &mut Vec<&Path>,
    report: &mut RollbackReport,
) -> Result<()> {
    if !force && !holds_what_skrills_left(entry, left_by_skrills)? {
        report.changed_since_sync.push(entry.path.clone());
        return Ok(());
    }
    if entry.kind == Kind::Symlink {
        #[cfg(unix)]
        {
            report.dirs_removed += restore_link(entry, created_dirs)?;
            report.restored += 1;
        }
        #[cfg(not(unix))]
        report.not_restorable.push(entry.path.clone());
        return Ok(());
    }
    match blob {
        Some(blob) => {
            report.dirs_removed += restore_file(entry, blob, created_dirs)?;
            report.restored += 1;
        }
        None => {
            if delete_created(&entry.path)? {
                report.removed += 1;
            }
        }
    }
    Ok(())
}

/// Whether `entry`'s path holds what a sync of skrills left there
/// (`left_by_skrills`), or still holds what it held before the sync. With no
/// after-state on record (recording it failed), only the prior state counts,
/// so an edit made since is kept rather than overwritten unseen.
fn holds_what_skrills_left(entry: &Entry, left_by_skrills: &[&After]) -> Result<bool> {
    if entry.kind == Kind::Symlink {
        if let (Ok(target), Some(prior)) = (
            std::fs::read_link(&entry.path),
            entry.link_target.as_deref(),
        ) {
            if target == prior {
                return Ok(true);
            }
        }
    }
    let Some(now) = current_state(&entry.path)? else {
        return Ok(false);
    };
    let prior = match (entry.prior, entry.kind) {
        (Prior::Absent, _) => Some(After::Absent),
        (Prior::File, Kind::File) => entry.prior_hash.clone().map(After::File),
        (Prior::File, _) => None,
    };
    Ok(prior.as_ref() == Some(&now) || left_by_skrills.contains(&&now))
}

/// The newest after-state per path across `newer`, the snapshots taken
/// after the one being rolled back (newest first, as [`list`] gives them).
///
/// A later sync that rewrote a path left it in that state, so finding it
/// there means skrills made the change, not the user. A manifest that
/// cannot be read is skipped with a warning: its paths then fall back to
/// the rolled-back snapshot's own after-state, which keeps more, not less.
fn later_after_states(
    root: &Path,
    newer: &[SnapshotInfo],
) -> std::collections::HashMap<PathBuf, After> {
    let mut states = std::collections::HashMap::new();
    for snapshot in newer.iter().rev() {
        match read_manifest(&root.join(&snapshot.name)) {
            Ok(entries) => states.extend(
                entries
                    .into_iter()
                    .filter_map(|entry| Some((entry.path, entry.after?))),
            ),
            Err(e) => tracing::warn!(
                snapshot = %snapshot.name,
                error = %e,
                "Ignoring an unreadable newer snapshot while checking for later changes"
            ),
        }
    }
    states
}

/// What `path` holds now, in the terms of an after-line; `None` for
/// something no after-line describes (a link or special file).
/// The type is checked before any read, so a fifo is never opened.
fn current_state(path: &Path) -> Result<Option<After>> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => Ok(Some(After::Dir)),
        Ok(meta) if meta.is_file() => {
            let bytes = std::fs::read(path)
                .with_context(|| format!("Failed to read {}", path.display()))?;
            Ok(Some(After::File(hash_content(&bytes))))
        }
        Ok(_) => Ok(None),
        Err(e) if is_gone(&e) => Ok(Some(After::Absent)),
        Err(e) => Err(e).with_context(|| format!("Failed to inspect {}", path.display())),
    }
}

/// Whether `error` from inspecting a path means nothing is there: it is
/// missing, or one of its parents is no longer a directory.
fn is_gone(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Removes a directory the sync created if it is still an empty directory.
/// Returns whether it was removed; something else at the path, or a
/// directory the user has put files in since, is not an error.
fn remove_created_dir(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => match remove_dir(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => Ok(false),
            Err(e) => Err(e).with_context(|| format!("Failed to remove {}", path.display())),
        },
        Ok(_) => Ok(false),
        Err(e) if is_gone(&e) => Ok(false),
        Err(e) => Err(e).with_context(|| format!("Failed to inspect {}", path.display())),
    }
}

/// Reads a snapshot's manifest. A final line without its newline is a write
/// an interrupt cut short, so it is skipped; any other bad line is an error.
/// After-lines are folded into the entry for their path, the last one
/// winning; one for a path with no entry is ignored.
pub(crate) fn read_manifest(dir: &Path) -> Result<Vec<Entry>> {
    let path = dir.join(MANIFEST_FILE);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("Failed to read {}", path.display()))?;
    let lines: Vec<&str> = text.lines().collect();
    let mut entries: Vec<Entry> = Vec::with_capacity(lines.len());
    let mut by_path = std::collections::HashMap::new();
    for (index, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str(line) {
            Ok(ManifestLine::Entry(entry)) => {
                by_path.insert(entry.path.clone(), entries.len());
                entries.push(entry);
            }
            Ok(ManifestLine::After(after_line)) => match by_path.get(&after_line.path) {
                Some(&position) => entries[position].after = Some(after_line.after),
                None => tracing::warn!(
                    path = %after_line.path.display(),
                    "Ignoring an after-line for a path the snapshot never recorded"
                ),
            },
            Err(_) if index + 1 == lines.len() && !text.ends_with('\n') => {
                tracing::warn!(path = %path.display(), "Ignoring a manifest line cut short by an interrupt");
            }
            Err(e) => bail!("{}: line {}: {e}", path.display(), index + 1),
        }
    }
    Ok(entries)
}

/// Validates `entry` and returns the blob holding its prior bytes, or `None`
/// for a path that did not exist.
fn checked_blob(dir: &Path, entry: &Entry) -> Result<Option<PathBuf>> {
    if !entry.path.is_absolute() {
        bail!(
            "refusing manifest path {}: not absolute",
            entry.path.display()
        );
    }
    if entry
        .path
        .components()
        .any(|part| part == Component::ParentDir)
    {
        bail!(
            "refusing manifest path {}: contains `..`",
            entry.path.display()
        );
    }
    if entry.prior == Prior::Absent {
        if matches!(entry.kind, Kind::Symlink | Kind::Special) {
            bail!(
                "manifest entry for {} is a link or special file recorded as absent",
                entry.path.display()
            );
        }
        return Ok(None);
    }
    match entry.kind {
        Kind::Symlink if entry.link_target.is_none() => bail!(
            "manifest entry for {} is a symlink with no link target",
            entry.path.display()
        ),
        Kind::Symlink | Kind::Special | Kind::Dir => return Ok(None),
        Kind::File => {}
    }
    let hash = entry
        .prior_hash
        .as_deref()
        .filter(|hash| {
            hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
        .ok_or_else(|| {
            anyhow!(
                "manifest entry for {} has no valid prior hash",
                entry.path.display()
            )
        })?;
    let blob = dir.join(BLOB_DIR).join(hash);
    if !blob.is_file() {
        bail!(
            "snapshot is missing the saved content of {}",
            entry.path.display()
        );
    }
    // Checked here as well as on restore, so a corrupt blob refuses the
    // rollback before anything changes rather than halfway through it.
    let bytes =
        std::fs::read(&blob).with_context(|| format!("Failed to read {}", blob.display()))?;
    if hash_content(&bytes) != hash {
        bail!("saved content of {} is corrupt", entry.path.display());
    }
    Ok(Some(blob))
}

/// Writes the prior bytes and mode back to the path itself, replacing a
/// symlink there rather than writing through it. Returns how many created
/// directories it removed to make room.
fn restore_file(entry: &Entry, blob: &Path, created_dirs: &mut Vec<&Path>) -> Result<usize> {
    let bytes =
        std::fs::read(blob).with_context(|| format!("Failed to read {}", blob.display()))?;
    if Some(hash_content(&bytes).as_str()) != entry.prior_hash.as_deref() {
        bail!("saved content of {} is corrupt", entry.path.display());
    }
    let dirs_removed = clear_directory_in_the_way(&entry.path, created_dirs)?;
    replace_file_unrecorded(&entry.path, &bytes, entry.mode)
        .with_context(|| format!("Failed to restore {}", entry.path.display()))?;
    Ok(dirs_removed)
}

/// Removes a directory a sync put where `path` held a file or link, so the
/// file or link can come back. The sync's own files in it are gone by now,
/// so the directories it created under `path` are removed first, deepest
/// first, and taken off `created_dirs`; what is left must be empty, or it
/// is the user's and the restore fails. Returns how many directories went.
fn clear_directory_in_the_way(path: &Path, created_dirs: &mut Vec<&Path>) -> Result<usize> {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir()) {
        return Ok(0);
    }
    let mut below: Vec<&Path> = created_dirs
        .iter()
        .copied()
        .filter(|dir| dir.starts_with(path) && *dir != path)
        .collect();
    created_dirs.retain(|dir| !below.contains(dir));
    below.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
    let mut removed = 0;
    for dir in below {
        if remove_created_dir(dir)? {
            removed += 1;
        }
    }
    remove_dir(path)
        .with_context(|| format!("{} is now a directory that is not empty", path.display()))?;
    Ok(removed)
}

/// Puts back a symlink the sync removed or replaced, pointing exactly where it
/// pointed before. Returns how many created directories it removed to make
/// room.
#[cfg(unix)]
fn restore_link(entry: &Entry, created_dirs: &mut Vec<&Path>) -> Result<usize> {
    let target = entry.link_target.as_deref().ok_or_else(|| {
        anyhow!(
            "manifest entry for {} is a symlink with no link target",
            entry.path.display()
        )
    })?;
    let dirs_removed = clear_directory_in_the_way(&entry.path, created_dirs)?;
    crate::adapters::utils::replace_with_symlink(&entry.path, target)
        .with_context(|| format!("Failed to restore the link {}", entry.path.display()))?;
    Ok(dirs_removed)
}

/// Deletes a file the sync created. Returns whether there was one to delete.
fn delete_created(path: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            tracing::warn!(path = %path.display(), "Leaving a directory where the sync had created a file");
            Ok(false)
        }
        Ok(_) => {
            remove_file(path).with_context(|| format!("Failed to delete {}", path.display()))?;
            Ok(true)
        }
        Err(e) if is_gone(&e) => Ok(false),
        Err(e) => Err(e).with_context(|| format!("Failed to inspect {}", path.display())),
    }
}
