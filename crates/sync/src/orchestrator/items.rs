//! Helpers the sync phases share: item filtering, previews and the
//! target lock.

use super::*;

/// Applies force/dry_run/skip_existing policy when syncing a collection of named items.
///
/// Encapsulates the shared conditional logic used by both commands and instructions
/// sync paths to avoid duplication.
pub(super) fn sync_items(
    items: Vec<Command>,
    force: bool,
    dry_run: bool,
    skip_existing: bool,
    read_existing: impl FnOnce() -> Result<Vec<Command>>,
    write_items: impl FnOnce(&[Command]) -> Result<WriteReport>,
) -> Result<WriteReport> {
    let get_name = |c: &Command| c.name.clone();
    if force || !skip_existing {
        if dry_run {
            return Ok(preview_items(&items, read_existing));
        }
        return write_items(&items);
    }

    // skip_existing is true (and not forced): partition into new vs existing
    let existing: HashSet<String> = read_existing()?
        .into_iter()
        .map(|item| existing_key(&get_name(&item)))
        .collect();

    if dry_run {
        let mut report = WriteReport::default();
        for item in &items {
            if existing.contains(&existing_key(&get_name(item))) {
                report.skipped.push(SkipReason::WouldOverwrite {
                    item: get_name(item),
                });
            } else {
                report.written += 1;
            }
        }
        return Ok(report);
    }

    let mut new_items = Vec::new();
    let mut skipped = Vec::new();

    for item in items {
        let name = get_name(&item);
        if existing.contains(&existing_key(&name)) {
            skipped.push(SkipReason::WouldOverwrite { item: name });
        } else {
            new_items.push(item);
        }
    }

    let mut report = if new_items.is_empty() {
        WriteReport::default()
    } else {
        write_items(&new_items)?
    };

    report.skipped.extend(skipped);
    Ok(report)
}

/// Dry-run count for file artifacts, made the way the writers decide.
///
/// An item whose target copy (matched by [`existing_key`]) already holds the
/// same bytes and every source module unchanged is `Unchanged`; anything else
/// counts as written. Exact for targets that copy bytes (Claude, Codex);
/// a target that transforms content on write (Cursor, Copilot agents) never
/// matches, so its preview can still over-count, never under-count. A target
/// that cannot be read previews every item as written.
pub(crate) fn preview_items(
    items: &[Command],
    read_target: impl FnOnce() -> Result<Vec<Command>>,
) -> WriteReport {
    preview_items_keyed(items, read_target, |c| existing_key(&c.name))
}

/// [`preview_items`] for skills: writers put a skill in its
/// [`skill_folder_name`](crate::adapters::utils::skill_folder_name) folder,
/// so `synced/abc/morning` is read back as `morning` and has to be matched
/// under that key.
pub(crate) fn preview_skill_items(
    items: &[Command],
    read_target: impl FnOnce() -> Result<Vec<Command>>,
) -> WriteReport {
    preview_items_keyed(items, read_target, |c| {
        existing_key(&crate::adapters::utils::skill_folder_name(c))
    })
}

/// Whether the target copy `held` already carries `item`'s bytes and every
/// one of its modules.
pub(crate) fn is_unchanged(held: &Command, item: &Command) -> bool {
    held.content == item.content
        && item.modules.iter().all(|m| {
            held.modules
                .iter()
                .any(|tm| tm.relative_path == m.relative_path && tm.content == m.content)
        })
}

pub(super) fn preview_items_keyed(
    items: &[Command],
    read_target: impl FnOnce() -> Result<Vec<Command>>,
    key: impl Fn(&Command) -> String,
) -> WriteReport {
    let mut report = WriteReport::default();
    let target = read_target().unwrap_or_else(|e| {
        tracing::warn!(error = %format!("{e:#}"), "Dry run could not read the target; counting every item");
        report.warnings.push(format!(
            "The preview could not read the target, so every item counts as a write: {e:#}"
        ));
        Vec::new()
    });
    let by_key: HashMap<String, &Command> = target.iter().map(|c| (key(c), c)).collect();
    for item in items {
        let unchanged = by_key
            .get(&key(item))
            .is_some_and(|t| is_unchanged(t, item));
        if unchanged {
            report.skipped.push(SkipReason::Unchanged {
                item: item.name.clone(),
            });
        } else {
            report.written += 1;
        }
    }
    report
}

/// Dry-run count for MCP servers: a server the target already holds with the
/// same settings is `Unchanged`.
pub(crate) fn preview_servers(
    servers: &HashMap<String, crate::common::McpServer>,
    target: &HashMap<String, crate::common::McpServer>,
) -> WriteReport {
    let mut report = WriteReport::default();
    for (name, server) in servers {
        if target.get(name) == Some(server) {
            report
                .skipped
                .push(SkipReason::Unchanged { item: name.clone() });
        } else {
            report.written += 1;
        }
    }
    report
}

/// Detects duplicate names in a collection, warns about each collision, and deduplicates
/// by keeping the first occurrence (highest-priority source).
///
/// Returns the deduplicated list and the count of dropped duplicates.
pub(super) fn dedup_by_name<Item>(
    items: Vec<Item>,
    kind: &str,
    get_name: impl Fn(&Item) -> String,
    get_source: impl Fn(&Item) -> String,
) -> (Vec<Item>, usize) {
    let mut seen: HashMap<String, String> = HashMap::new();
    let mut deduped = Vec::with_capacity(items.len());
    let mut dup_count = 0;

    for item in items {
        let name = get_name(&item);
        let source = get_source(&item);
        if let Some(first_source) = seen.get(&name) {
            tracing::warn!(
                kind = kind,
                name = %name,
                kept = %first_source,
                dropped = %source,
                "Duplicate {kind} /{name}: keeping from {first_source}, dropping from {source}",
            );
            dup_count += 1;
        } else {
            seen.insert(name, source);
            deduped.push(item);
        }
    }

    (deduped, dup_count)
}

/// Records an `UnsupportedField` skip when the target declares it cannot
/// write `field`, and says whether the phase may run.
///
/// The flags used to be advisory: the orchestrator logged and called the
/// writer anyway, so a target whose writer is a no-op reported success with
/// nothing written and no reason given.
pub(super) fn target_writes(
    supported: bool,
    field: &str,
    source: &str,
    target: &str,
    slot: &mut WriteReport,
) -> bool {
    if !supported {
        tracing::debug!(target, field, "Target cannot write this artifact; skipping");
        slot.skipped.push(SkipReason::UnsupportedField {
            field: field.to_string(),
            source_agent: source.to_string(),
            suggestion: format!("{target} has no place for {field}"),
        });
    }
    supported
}

/// Runs the phase for `kind` into its slot of the report.
///
/// A failure is written into the slot as a warning and marks the run failed,
/// and the remaining phases still run. The conflicts it found are forgotten,
/// since its write did not happen. The kill switch is the exception: once
/// it is engaged no phase may write, so its error ends the sync.
pub(super) fn run_phase(
    kind: ItemKind,
    ledger: &Ledger,
    slot: &mut WriteReport,
    failed: &mut bool,
    phase: impl FnOnce(&mut WriteReport) -> Result<()>,
) -> Result<()> {
    let name = kind.plural();
    let Err(e) = phase(slot) else {
        return Ok(());
    };
    if matches!(
        e.downcast_ref::<crate::error::SyncError>(),
        Some(
            crate::error::SyncError::TokenBudgetExceeded { .. }
                | crate::error::SyncError::KillSwitchEngaged
                | crate::error::SyncError::InteractiveAborted
        )
    ) {
        return Err(e);
    }
    tracing::error!(phase = name, error = %format!("{e:#}"), "Sync phase failed");
    slot.warnings.push(format!("{name} sync failed: {e:#}"));
    ledger.forget_found(kind);
    *failed = true;
    Ok(())
}

/// Drops items that came from a plugin named in `exclude_plugins`. Items with
/// no plugin origin are always kept.
pub(super) fn without_excluded_plugins(
    items: Vec<crate::common::Command>,
    params: &SyncParams,
) -> Vec<crate::common::Command> {
    if params.exclude_plugins.is_empty() {
        return items;
    }
    items
        .into_iter()
        .filter(|item| {
            item.plugin_origin
                .as_ref()
                .is_none_or(|o| !params.is_plugin_excluded(&o.plugin_name))
        })
        .collect()
}

/// Splits `items` into those to sync and those of a plugin the target loads
/// from Claude Code on its own (`natively`), which a copy would duplicate.
pub(super) fn split_loaded_natively(
    items: Vec<crate::common::Command>,
    natively: &std::collections::HashSet<String>,
) -> (Vec<crate::common::Command>, Vec<crate::common::Command>) {
    if natively.is_empty() {
        return (items, Vec::new());
    }
    items.into_iter().partition(|item| {
        item.plugin_origin.as_ref().is_none_or(|origin| {
            !natively.contains(&format!("{}@{}", origin.plugin_name, origin.publisher))
        })
    })
}

/// The form of a name that survives every adapter's sanitizer: writers strip
/// `.`, spaces and `/` or kebab-case, so `my.cmd`, `my-cmd` and `mycmd` can all
/// land in one file. Comparing these keys errs towards "already exists", which
/// in skip-existing mode means keeping the target copy.
pub(crate) fn existing_key(name: &str) -> String {
    let key: String = name
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect();
    if key.is_empty() {
        name.to_string()
    } else {
        key
    }
}

/// Forgets the conflict of each server the writer left as the target has it,
/// and names them: the target still holds its edits, so they are neither
/// reported as overwritten nor recorded.
pub(super) fn forget_kept_servers(ledger: &Ledger, report: &WriteReport) -> Vec<String> {
    let kept: Vec<String> = report
        .skipped
        .iter()
        .filter_map(|reason| match reason {
            SkipReason::Refused { item, .. } | SkipReason::AgentSpecificFeature { item, .. } => {
                Some(item.clone())
            }
            _ => None,
        })
        .collect();
    for name in &kept {
        ledger.forget(ItemKind::McpServer, name);
    }
    kept
}

/// The warning for a target that could not be read to look for conflicts.
pub(super) fn unchecked_conflicts(kind: ItemKind, error: &anyhow::Error) -> String {
    tracing::warn!(error = %format!("{error:#}"), "Could not read the target to look for conflicts");
    format!(
        "Conflicts were not checked for {}: could not read the target: {error:#}",
        kind.plural()
    )
}

/// Lock file in a target's config root that serializes syncs into it.
pub(super) const SYNC_LOCK_FILE: &str = ".skrills-sync.lock";

/// Waits for and takes the advisory lock on `root`'s [`SYNC_LOCK_FILE`]. The
/// lock is released when the returned file is dropped.
///
/// Opens the file directly, not through the recording helpers, and the
/// raw-mutation test allows it by name: the lock is not user content, and a
/// rollback that removed it could pull it from under a running sync.
pub(super) fn lock_target(root: &std::path::Path) -> Result<std::fs::File> {
    std::fs::create_dir_all(root)
        .with_context(|| format!("Failed to create {}", root.display()))?;
    let path = root.join(SYNC_LOCK_FILE);
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .with_context(|| format!("Failed to open {}", path.display()))?;
    file.lock()
        .with_context(|| format!("Failed to lock {}", path.display()))?;
    Ok(file)
}
