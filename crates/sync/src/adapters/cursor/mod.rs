//! Cursor adapter for reading/writing ~/.cursor configuration.
//!
//! ## Architecture
//!
//! Follows the modular pattern established by the Copilot adapter:
//! one sub-module per artifact type, coordinated by this module's
//! `AgentAdapter` trait implementation.
//!
//! ## Key differences from other adapters:
//!
//! - **Rules**: Cursor uses `.mdc` files with frontmatter (`description`, `globs`,
//!   `alwaysApply`) in `.cursor/rules/`. No other adapter writes this format.
//! - **Hooks**: Cursor supports 18+ lifecycle events (camelCase) vs Claude's 8
//!   (PascalCase). Event name mapping is handled in the hooks module.
//! - **Skills**: Cursor reads `name` and `description` frontmatter; the other Claude
//!   fields ride in a trailing comment the reader restores, and `model_hint` becomes an
//!   HTML comment. Trimmed body sections are not restored on a roundtrip.
//! - **Agents**: Field translation: `background` ↔ `is_background`, model name
//!   mapping, `tools`/`isolation` dropped (Cursor-only: `readonly`).
//! - **Commands**: Near-identical to Claude format (`.cursor/commands/*.md`).
//! - **MCP**: `.cursor/mcp.json` (similar to Claude's `.mcp.json`).

mod agents;
mod commands;
mod hooks;
mod mcp;
mod native_import;
mod paths;
mod rules;
mod skills;
pub(crate) mod utils;

#[cfg(test)]
mod tests;

use super::traits::{AgentAdapter, FieldSupport, MirrorOptions};
use crate::common::{Command, McpServer, PluginAsset, Preferences};
use crate::report::WriteReport;
use crate::Result;
use std::collections::HashMap;
use std::path::PathBuf;

/// Adapter for Cursor IDE configuration.
#[derive(Debug)]
pub struct CursorAdapter {
    root: PathBuf,
    kill_switch: Option<skrills_snapshot::KillSwitch>,
    /// The Claude Code home Cursor imports plugins from. `None` reads none,
    /// so a custom root never consults the real home.
    claude_dir: Option<PathBuf>,
}

impl CursorAdapter {
    /// Creates a new CursorAdapter with the default root (~/.cursor).
    pub fn new() -> Result<Self> {
        let root = paths::resolve_config_root()?;
        let copy_all = std::env::var(COPY_CLAUDE_PLUGINS_ENV).ok();
        let claude_dir = native_import_home(&root, copy_all.as_deref());
        Ok(Self {
            root,
            kill_switch: None,
            claude_dir,
        })
    }

    /// Creates a CursorAdapter with a custom root (for testing).
    pub fn with_root(root: PathBuf) -> Self {
        Self {
            root,
            kill_switch: None,
            claude_dir: None,
        }
    }

    /// The `plugin@marketplace` ids Cursor loads from Claude Code itself.
    fn imported_plugin_ids(&self) -> std::collections::HashSet<String> {
        self.claude_dir
            .as_deref()
            .map(native_import::imported_plugin_ids)
            .unwrap_or_default()
    }

    /// Action items for imported plugins Cursor loads at an older version
    /// than the plugin cache holds.
    fn stale_install_notices(&self) -> Vec<String> {
        self.claude_dir
            .as_deref()
            .map(native_import::stale_install_notices)
            .unwrap_or_default()
    }

    /// Reads the plugins Cursor imports from `claude_dir` (for testing).
    #[cfg(test)]
    #[must_use]
    pub(crate) fn with_claude_dir(mut self, claude_dir: PathBuf) -> Self {
        self.claude_dir = Some(claude_dir);
        self
    }

    /// Attach a [`KillSwitch`](skrills_snapshot::KillSwitch) so that mutating
    /// operations refuse with [`SyncError::KillSwitchEngaged`](crate::SyncError)
    /// when the cold-window engine has engaged it (FR12).
    #[must_use]
    pub fn with_kill_switch(mut self, switch: skrills_snapshot::KillSwitch) -> Self {
        self.kill_switch = Some(switch);
        self
    }

    /// Fields Cursor handles in at least one direction. The two directional
    /// methods narrow this: only `plugin_assets` differs between them.
    fn field_support() -> FieldSupport {
        FieldSupport {
            commands: true,
            mcp_servers: true,
            preferences: false, // Cursor preferences are not yet mapped
            skills: true,
            hooks: true,
            agents: true,
            instructions: true,  // Rules (.mdc) mapped via instructions
            plugin_assets: true, // Cursor mirrors Claude's plugin cache
        }
    }
}

impl AgentAdapter for CursorAdapter {
    fn decision_scope(&self, kind: crate::decision::ItemKind) -> crate::decision::DecisionScope {
        use crate::decision::{DecisionScope, ItemKind};
        match kind {
            ItemKind::Command | ItemKind::Agent | ItemKind::McpServer => DecisionScope::PerItem,
            _ => DecisionScope::WholeCategory,
        }
    }

    fn name(&self) -> &str {
        "cursor"
    }

    fn config_root(&self) -> PathBuf {
        self.root.clone()
    }

    /// Cursor receives the plugin mirror and is never a source for it:
    /// `read_plugin_assets` is not implemented, and the trait default's empty
    /// result is indistinguishable from a source that genuinely had none.
    fn read_support(&self) -> FieldSupport {
        FieldSupport {
            plugin_assets: false,
            ..Self::field_support()
        }
    }

    fn write_support(&self) -> FieldSupport {
        Self::field_support()
    }

    fn read_commands(&self, _include_marketplace: bool) -> Result<Vec<Command>> {
        commands::read_commands(&self.root)
    }

    fn read_mcp_servers(&self) -> Result<HashMap<String, McpServer>> {
        mcp::read_mcp_servers(&self.root)
    }

    fn read_preferences(&self) -> Result<Preferences> {
        Ok(Preferences::default())
    }

    fn read_skills(&self) -> Result<Vec<Command>> {
        skills::read_skills(&self.root)
    }

    fn read_hooks(&self) -> Result<Vec<Command>> {
        hooks::read_hooks(&self.root)
    }

    fn read_agents(&self) -> Result<Vec<Command>> {
        agents::read_agents(&self.root)
    }

    fn read_instructions(&self) -> Result<Vec<Command>> {
        rules::read_rules(&self.root)
    }

    fn write_commands(&self, commands: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        commands::write_commands(&self.root, commands)
    }

    fn write_mcp_servers(&self, servers: &HashMap<String, McpServer>) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        mcp::write_mcp_servers(&self.root, servers)
    }

    fn write_preferences(&self, _prefs: &Preferences) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        let mut report = WriteReport::default();
        report
            .skipped
            .push(crate::report::SkipReason::AgentSpecificFeature {
                item: "preferences".to_string(),
                feature: "Cursor preferences mapping not yet implemented".to_string(),
                suggestion: "Preferences sync is not supported for Cursor".to_string(),
            });
        Ok(report)
    }

    fn write_skills(&self, skills: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        skills::write_skills(&self.root, skills)
    }

    fn remove_flat_skill_copies(&self, folders: &[String], dry_run: bool) -> Result<WriteReport> {
        if !dry_run {
            crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        }
        Ok(skills::remove_flat_copies(&self.root, folders, dry_run))
    }

    fn mirrored_skill_folders(&self, pending: &[PluginAsset]) -> std::collections::HashSet<String> {
        use crate::adapters::utils::{sanitize_name_kebab, SYNCED_MARKER};

        let imported = self
            .claude_dir
            .as_deref()
            .map(native_import::imported_skill_dirs)
            .unwrap_or_default();
        // The marker tells a skill the mirror wrote from the user's own.
        let local_dir = self.root.join("plugins/local");
        let mirrored = walkdir::WalkDir::new(&local_dir)
            .into_iter()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_name() == SYNCED_MARKER)
            .filter_map(|entry| entry.path().parent().map(PathBuf::from))
            .filter(|dir| dir.join("SKILL.md").is_file());
        let plan = plan_mirror(&local_dir, pending, &self.imported_plugin_ids());
        let to_mirror = plan
            .accepted
            .iter()
            .flat_map(|(dir_name, batch)| batch.iter().map(move |asset| (dir_name, asset)))
            .map(|(dir_name, asset)| local_dir.join(dir_name).join(&asset.relative_path))
            .filter(|path| path.file_name().is_some_and(|name| name == "SKILL.md"))
            .filter_map(|path| path.parent().map(PathBuf::from));
        mirrored
            .chain(imported)
            .chain(to_mirror)
            .filter_map(|dir| Some(sanitize_name_kebab(dir.file_name()?.to_str()?)))
            .collect()
    }

    /// The default byte compare, plus the skills Cursor will not load, so a
    /// dry run names them before anything is written.
    fn preview_skills(&self, skills: &[Command]) -> Result<WriteReport> {
        let mut report = crate::orchestrator::preview_skill_items(skills, || self.read_skills());
        report.action_needed.extend(skills.iter().filter_map(|s| {
            crate::adapters::shared_skills::missing_description_notice(s, "Cursor")
        }));
        Ok(report)
    }

    fn remove_legacy_skill_folders(
        &self,
        skills: &[(String, String)],
        dry_run: bool,
    ) -> Result<WriteReport> {
        if !dry_run {
            crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        }
        Ok(skills::remove_legacy_folders(&self.root, skills, dry_run))
    }

    fn plugins_loaded_natively(&self) -> std::collections::HashSet<String> {
        self.imported_plugin_ids()
    }

    fn remove_copies_loaded_natively(
        &self,
        kind: crate::decision::ItemKind,
        items: &[Command],
        dry_run: bool,
    ) -> Result<WriteReport> {
        use crate::decision::ItemKind;
        if !dry_run {
            crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        }
        Ok(match kind {
            ItemKind::Command => native_import::remove_matching_copies(
                &self.root,
                &paths::commands_dir(&self.root),
                items,
                commands::render_command,
                "command",
                dry_run,
            ),
            ItemKind::Agent => native_import::remove_matching_copies(
                &self.root,
                &paths::agents_dir(&self.root),
                items,
                agents::render_agent,
                "agent",
                dry_run,
            ),
            _ => WriteReport::default(),
        })
    }

    fn write_hooks(&self, hooks: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        hooks::write_hooks(&self.root, hooks)
    }

    fn write_agents(&self, agents: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        agents::write_agents(&self.root, agents)
    }

    fn write_instructions(&self, instructions: &[Command]) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        rules::write_rules(&self.root, instructions)
    }

    /// Mirrors plugin content into `~/.cursor/plugins/local/<plugin>/`,
    /// preserving each file's path within the plugin.
    ///
    /// Carries skill bodies and runtime scripts when the reader ran with
    /// `full_mirror = true`. The orchestrator then drops those same skills from
    /// the flat `~/.cursor/skills` copy so nothing is written twice, while
    /// skills that come from no plugin keep going there. A batch that carries no
    /// plugin manifest is refused per plugin: Cursor cannot load a
    /// `plugins/local/<p>/` without one.
    ///
    /// Claude's `.claude-plugin/` manifest directory is renamed to the
    /// `.cursor-plugin/` name Cursor reads, and `hooks/hooks.json` is rewritten
    /// to Cursor's hook layout.
    fn write_plugin_assets(&self, assets: &[PluginAsset]) -> Result<WriteReport> {
        self.write_plugin_assets_with(assets, &MirrorOptions::default())
    }

    fn write_plugin_assets_with(
        &self,
        assets: &[PluginAsset],
        options: &MirrorOptions,
    ) -> Result<WriteReport> {
        crate::adapters::utils::ensure_not_engaged(self.kill_switch.as_ref())?;
        use std::collections::HashSet;
        use std::path::PathBuf;

        let mut report = WriteReport::default();

        if assets.is_empty() {
            return Ok(report);
        }

        let local_dir = self.root.join("plugins").join("local");
        crate::adapters::utils::create_dir_all(&local_dir)?;

        let plan = plan_mirror(&local_dir, assets, &self.imported_plugin_ids());
        for reason in &plan.refusals {
            tracing::warn!(%reason, "Refusing plugin mirror");
        }
        report.warnings.extend(plan.refusals);
        report
            .action_needed
            .extend(cursor_marketplace_duplicates(&self.root, assets));
        report.action_needed.extend(self.stale_install_notices());

        for (dir_name, batch) in &plan.accepted {
            let plugin_dir = local_dir.join(dir_name);
            if let Err(e) = crate::adapters::utils::create_dir_all(&plugin_dir) {
                tracing::warn!(plugin = %dir_name, error = %e, "Could not create plugin mirror");
                report.warnings.push(format!(
                    "Could not create plugin mirror {}: {e}",
                    plugin_dir.display()
                ));
                continue;
            }
            // Read before this run writes anything: only a directory skrills
            // already owned may have files swept out of it.
            let already_marked = has_mirror_marker(&plugin_dir);
            let ledger = match already_marked.then(|| read_ledger(&plugin_dir)) {
                None => Ok(None),
                Some(read) => read,
            };

            let mut kept: HashSet<PathBuf> = HashSet::new();
            for asset in batch {
                if let Some(dest) =
                    write_one_asset(&plugin_dir, dir_name, asset, already_marked, &mut report)
                {
                    kept.insert(dest);
                }
            }
            let plugin = batch.first().map(|asset| asset.plugin_name.as_str());
            mark_skill_dirs(&plugin_dir, dir_name, plugin, &mut kept, &mut report);

            // Only a batch carrying the plugin's own manifest describes the whole
            // plugin, so only then can an absent file be read as "upstream
            // dropped it" rather than "this batch did not include it".
            if plan.authoritative.contains(dir_name) {
                let ledger = match ledger {
                    Ok(ledger) => ledger,
                    Err(e) => {
                        // Without the ledger nothing says which files sync
                        // wrote, and rewriting the marker would forget them.
                        report.warnings.push(unreadable_marker(
                            dir_name,
                            &e,
                            "no stale file was removed and the marker was left as it is",
                        ));
                        continue;
                    }
                };
                let carried = match &ledger {
                    Some(listed) => sweep_ledger(
                        &plugin_dir,
                        dir_name,
                        listed,
                        &kept,
                        options.keep_versions,
                        &mut report,
                    ),
                    None if already_marked && !options.keep_versions => {
                        sweep_unreferenced(&plugin_dir, dir_name, &kept, &mut report);
                        Vec::new()
                    }
                    None => Vec::new(),
                };
                let marker = plugin_dir.join(MIRROR_MARKER);
                if crate::adapters::utils::symlink_below(&plugin_dir, &marker).is_some() {
                    // Writing through it would replace the file it points to.
                    report.warnings.push(format!(
                        "plugins/local/{dir_name}/{MIRROR_MARKER} is a symlink, so the directory \
                         was not marked as skrills-managed"
                    ));
                } else if let Err(e) = crate::adapters::utils::write_file(
                    &marker,
                    ledger_body(&plugin_dir, &kept, &carried),
                ) {
                    tracing::warn!(plugin = %dir_name, error = %e, "Could not stamp mirror marker");
                    report.warnings.push(format!(
                        "Could not mark plugins/local/{dir_name} as skrills-managed, so it will \
                         not be pruned later: {e}"
                    ));
                }
            }
        }

        let mut unhooked = Vec::new();
        if !plan.imported.is_empty() {
            report.warnings.push(not_mirrored_notice(&plan.imported));
            if !options.keep_versions {
                let (marked, warnings) = marked_mirror_dirs(&local_dir);
                report.warnings.extend(warnings);
                for name in marked.iter().filter(|name| plan.imported.contains(*name)) {
                    if prune_mirror(&local_dir, name, IMPORTED_PLUGIN, &mut report) {
                        unhooked.push(name.clone());
                    }
                }
            }
            // Checked on every sync, not only the one that prunes: the prune
            // drops the marker, and Cursor keeps loading what is left.
            for name in &plan.imported {
                let plugin_dir = local_dir.join(name);
                if is_real_dir(&plugin_dir) && !has_mirror_marker(&plugin_dir) {
                    report
                        .action_needed
                        .extend(leftover_skills_notice(&plugin_dir, &[]));
                }
            }
        }

        // A batch with no complete plugin in it says nothing about which plugins
        // are still installed, so it must not prune anything.
        if !plan.authoritative.is_empty() {
            prune_stale_mirrors(&local_dir, &plan.present, &mut unhooked, &mut report);
        }
        report.action_needed.extend(restart_notice(&unhooked));

        Ok(report)
    }

    fn preview_plugin_assets(&self, assets: &[PluginAsset]) -> Result<WriteReport> {
        let mut report = WriteReport::default();
        if assets.is_empty() {
            return Ok(report);
        }

        let local_dir = self.root.join("plugins").join("local");
        let plan = plan_mirror(&local_dir, assets, &self.imported_plugin_ids());
        report.warnings.extend(plan.refusals);
        report.written = plan.accepted.values().map(Vec::len).sum();
        let mut unhooked = Vec::new();
        report
            .action_needed
            .extend(cursor_marketplace_duplicates(&self.root, assets));
        report.action_needed.extend(self.stale_install_notices());
        if !plan.imported.is_empty() {
            report.warnings.push(not_mirrored_notice(&plan.imported));
            let (marked, warnings) = marked_mirror_dirs(&local_dir);
            report.warnings.extend(warnings);
            for name in marked.iter().filter(|name| plan.imported.contains(*name)) {
                report
                    .warnings
                    .push(format!("Would prune {IMPORTED_PLUGIN}: {name}"));
                if prune_would_take_hooks(&local_dir.join(name)) {
                    unhooked.push(name.clone());
                }
            }
            for name in &plan.imported {
                let plugin_dir = local_dir.join(name);
                if !is_real_dir(&plugin_dir) {
                    continue;
                }
                // A marked mirror keeps what its ledger lists until the prune
                // removes it; an unmarked directory keeps everything.
                let listed = if has_mirror_marker(&plugin_dir) {
                    match read_ledger(&plugin_dir) {
                        Ok(Some(listed)) => listed,
                        // Removed whole, or not removed at all.
                        Ok(None) | Err(_) => continue,
                    }
                } else {
                    Vec::new()
                };
                report
                    .action_needed
                    .extend(leftover_skills_notice(&plugin_dir, &listed));
            }
        }

        if !plan.authoritative.is_empty() {
            let (marked, warnings) = marked_mirror_dirs(&local_dir);
            report.warnings.extend(warnings);
            for name in marked {
                if plan.present.contains(&name) {
                    continue;
                }
                match read_ledger(&local_dir.join(&name)) {
                    Ok(listed) => {
                        report
                            .warnings
                            .push(format!("Would prune stale plugin mirror: {name}"));
                        if prune_would_take_hooks(&local_dir.join(&name)) {
                            unhooked.push(name.clone());
                        }
                        if let Some(listed) = listed {
                            report
                                .action_needed
                                .extend(leftover_skills_notice(&local_dir.join(&name), &listed));
                        }
                    }
                    Err(e) => report.warnings.push(unreadable_marker(
                        &name,
                        &e,
                        "the stale mirror would not be pruned",
                    )),
                }
            }
        }
        report.action_needed.extend(restart_notice(&unhooked));

        Ok(report)
    }
}

/// The action item for skills in `plugin_dir` that its ledger does not list,
/// so a prune leaves them. A mirror from before the ledger wrote them, sync
/// cannot prove it did, and Cursor loads `skills/<s>/SKILL.md` from a
/// `plugins/local` directory whether or not a manifest is left.
fn leftover_skills_notice(
    plugin_dir: &std::path::Path,
    listed: &[std::path::PathBuf],
) -> Option<String> {
    let mut leftover: Vec<String> = std::fs::read_dir(plugin_dir.join("skills"))
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|entry| entry.path().join("SKILL.md").is_file())
        .filter(|entry| {
            let rel = std::path::Path::new("skills")
                .join(entry.file_name())
                .join("SKILL.md");
            !listed.contains(&rel)
        })
        .map(|entry| entry.path().display().to_string())
        .collect();
    if leftover.is_empty() {
        return None;
    }
    leftover.sort();
    Some(format!(
        "{} holds skills sync has no record of writing, and Cursor loads them beside the \
         plugin it imports from Claude Code: {}. Delete them if they duplicate it.",
        plugin_dir.display(),
        leftover.join(", ")
    ))
}

/// Whether `path` is a directory itself rather than a link to one.
fn is_real_dir(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// How a mirror removed for being loaded from Claude Code is named.
const IMPORTED_PLUGIN: &str = "plugin Cursor loads from Claude Code";

/// The warning naming the plugins left to Cursor's own import.
fn not_mirrored_notice(imported: &std::collections::BTreeSet<String>) -> String {
    format!(
        "Not mirrored, since Cursor loads them from Claude Code itself: {}. If your Cursor \
         does not list them, set {COPY_CLAUDE_PLUGINS_ENV}=1 to copy them anyway.",
        imported.iter().cloned().collect::<Vec<_>>().join(", ")
    )
}

/// Set to `1` or `true` when Cursor does not load Claude Code plugins (its
/// server can turn that import off), so sync copies every plugin itself.
const COPY_CLAUDE_PLUGINS_ENV: &str = "SKRILLS_CURSOR_COPY_CLAUDE_PLUGINS";

/// The Claude Code home Cursor imports plugins from: `$HOME/.claude`, beside
/// Cursor's own root. `None` when `copy_all` (the value of
/// [`COPY_CLAUDE_PLUGINS_ENV`]) asks sync to copy every plugin.
fn native_import_home(root: &std::path::Path, copy_all: Option<&str>) -> Option<PathBuf> {
    if copy_all.is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true")) {
        return None;
    }
    root.parent().map(|home| home.join(".claude"))
}

/// One item per plugin in the batch that Cursor's own marketplace also
/// installed. Cursor then lists its skills twice, and only the user can
/// uninstall either copy. Cursor loads `plugins/cache/cursor-public`; other
/// marketplace caches there were not loaded by cursor-agent 2026.12.02.
fn cursor_marketplace_duplicates(root: &std::path::Path, assets: &[PluginAsset]) -> Vec<String> {
    let names: std::collections::BTreeSet<&str> = assets
        .iter()
        .map(|asset| asset.plugin_name.as_str())
        .collect();
    names
        .into_iter()
        .filter(|name| crate::adapters::utils::sanitize_name(name) == *name)
        .filter_map(|name| {
            let installed = root.join("plugins/cache/cursor-public").join(name);
            installed.is_dir().then(|| {
                format!(
                    "{name} is installed from Cursor's marketplace ({}) and also reaches Cursor \
                     from Claude Code, so Cursor lists its skills twice. Uninstall it in Cursor, \
                     or disable it in Claude Code.",
                    installed.display()
                )
            })
        })
        .collect()
}

/// Marker file stamped into every plugin directory this adapter mirrors.
///
/// `plugins/local/` is also where a Cursor user keeps hand-made plugins, so
/// pruning only ever deletes a directory carrying this file. A mirror written by
/// a build that predates the marker is therefore never deleted; it gains one on
/// the next completed mirror of that plugin and is prunable from then on.
pub(crate) const MIRROR_MARKER: &str = ".skrills-mirror";

/// Whether `dir` carries [`MIRROR_MARKER`] as a regular file. A symlink there
/// proves nothing about who made the directory.
fn has_mirror_marker(dir: &std::path::Path) -> bool {
    std::fs::symlink_metadata(dir.join(MIRROR_MARKER)).is_ok_and(|meta| meta.is_file())
}

/// First line of [`MIRROR_MARKER`], so whoever finds the file knows what wrote it.
const MIRROR_MARKER_BODY: &str =
    "Written by `skrills sync`. Deleting this file stops sync from pruning this directory.";

/// Second line of a marker that carries a ledger: the paths below it, one per
/// line and relative to the plugin directory, are the files sync wrote. Sweep
/// and prune remove only those, so files a plugin's hooks create at run time
/// (memory-palace keeps session data in its mirror) are never touched. A
/// marker without this line predates the ledger.
const LEDGER_HEADING: &str = "Files written by sync (only these are ever removed):";

/// The ledger in `plugin_dir`'s marker, or `None` for a marker that predates
/// it. A marker that cannot be read is an error, not a pre-ledger marker:
/// read as one, it let the cleanup remove files sync never wrote.
fn read_ledger(plugin_dir: &std::path::Path) -> std::io::Result<Option<Vec<std::path::PathBuf>>> {
    let body = std::fs::read_to_string(plugin_dir.join(MIRROR_MARKER))?;
    let mut lines = body.lines();
    lines.next();
    Ok((lines.next() == Some(LEDGER_HEADING)).then(|| {
        lines
            .filter(|line| !line.is_empty())
            .map(std::path::PathBuf::from)
            .collect()
    }))
}

/// The warning for a marker [`read_ledger`] could not read.
fn unreadable_marker(dir_name: &str, error: &std::io::Error, skipped: &str) -> String {
    format!("Could not read plugins/local/{dir_name}/{MIRROR_MARKER} ({error}), so {skipped}")
}

/// Marker body listing `kept` (absolute) and `carried` (relative) paths.
fn ledger_body(
    plugin_dir: &std::path::Path,
    kept: &std::collections::HashSet<std::path::PathBuf>,
    carried: &[std::path::PathBuf],
) -> Vec<u8> {
    let mut listed: Vec<String> = kept
        .iter()
        .filter_map(|path| path.strip_prefix(plugin_dir).ok())
        .chain(carried.iter().map(std::path::PathBuf::as_path))
        .filter_map(|path| path.to_str())
        .filter(|path| !path.contains('\n'))
        .map(str::to_owned)
        .collect();
    listed.sort();
    listed.dedup();
    let mut body = format!("{MIRROR_MARKER_BODY}\n{LEDGER_HEADING}\n");
    for path in listed {
        body.push_str(&path);
        body.push('\n');
    }
    body.into_bytes()
}

/// Whether `plugin_dir/.cursor-plugin/plugin.json` names the plugin `batch`
/// belongs to.
fn manifest_names_plugin(plugin_dir: &std::path::Path, batch: &[&PluginAsset]) -> bool {
    let Some(plugin) = batch.first().map(|asset| asset.plugin_name.as_str()) else {
        return false;
    };
    std::fs::read(plugin_dir.join(".cursor-plugin").join("plugin.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .is_some_and(|manifest| manifest.get("name").and_then(|n| n.as_str()) == Some(plugin))
}

/// What a write batch resolves to.
struct MirrorPlan<'a> {
    /// Destination directory name mapped to the assets going into it.
    accepted: std::collections::BTreeMap<String, Vec<&'a PluginAsset>>,
    /// Directories whose batch carried the plugin's own manifest, so the batch
    /// is the complete content of that plugin.
    authoritative: std::collections::HashSet<String>,
    /// One message per refused plugin.
    refusals: Vec<String>,
    /// Every directory some plugin in the batch maps to, refused or not. A
    /// refused plugin is still installed, so pruning must leave its mirror.
    present: std::collections::HashSet<String>,
    /// Directories of plugins left out because Cursor loads them from Claude
    /// Code itself.
    imported: std::collections::BTreeSet<String>,
}

/// Groups a batch by destination directory and refuses every plugin that cannot
/// be mirrored safely.
///
/// Refusals are per plugin and never an `Err`: plugin assets are the last step
/// of a sync, so returning `Err` here would discard the report for the commands,
/// MCP servers and preferences already written in the same run.
fn plan_mirror<'a>(
    local_dir: &std::path::Path,
    assets: &'a [PluginAsset],
    imported_ids: &std::collections::HashSet<String>,
) -> MirrorPlan<'a> {
    use crate::adapters::utils::sanitize_name;
    use std::collections::{BTreeMap, BTreeSet, HashSet};

    struct Grouped<'a> {
        /// Distinct `publisher/plugin` identities landing in this directory.
        identities: BTreeSet<String>,
        assets: Vec<&'a PluginAsset>,
    }

    let manifest_rel = std::path::Path::new(".claude-plugin").join("plugin.json");

    let mut grouped: BTreeMap<String, Grouped<'a>> = BTreeMap::new();
    let mut imported = BTreeSet::new();
    for asset in assets {
        if imported_ids.contains(&format!("{}@{}", asset.plugin_name, asset.publisher)) {
            imported.insert(sanitize_name(&asset.plugin_name));
            continue;
        }
        let entry = grouped
            .entry(sanitize_name(&asset.plugin_name))
            .or_insert_with(|| Grouped {
                identities: BTreeSet::new(),
                assets: Vec::new(),
            });
        entry
            .identities
            .insert(format!("{}/{}", asset.publisher, asset.plugin_name));
        entry.assets.push(asset);
    }

    let mut accepted = BTreeMap::new();
    let mut authoritative = HashSet::new();
    let mut refusals = Vec::new();
    let present: HashSet<String> = grouped.keys().chain(&imported).cloned().collect();

    for (dir_name, group) in grouped {
        let identities = group
            .identities
            .iter()
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");

        if dir_name.is_empty() {
            refusals.push(format!(
                "Skipped plugin {identities}: the name sanitizes to an empty directory name, \
                 which would write into plugins/local itself"
            ));
            continue;
        }

        // Sanitizing strips dots and slashes, so `my.plugin` and `myplugin`, or
        // the same plugin name from two marketplaces, resolve to one directory.
        // Merging their trees makes the on-disk winner flip on every run.
        if group.identities.len() > 1 {
            refusals.push(format!(
                "Skipped {} plugins that all map to plugins/local/{dir_name}: {identities}. \
                 Rename or exclude one of them so each plugin gets its own directory.",
                group.identities.len()
            ));
            continue;
        }

        let carries_manifest = group
            .assets
            .iter()
            .any(|asset| asset.relative_path == manifest_rel);
        if carries_manifest {
            authoritative.insert(dir_name.clone());
        } else if !local_dir
            .join(&dir_name)
            .join(".cursor-plugin")
            .join("plugin.json")
            .exists()
        {
            refusals.push(format!(
                "Skipped plugin {identities}: the batch carries no .claude-plugin/plugin.json and \
                 plugins/local/{dir_name} has no manifest, so Cursor could not load what was \
                 written. Sync with the full plugin mirror."
            ));
            continue;
        }

        accepted.insert(dir_name, group.assets);
    }
    // Another plugin mirrored into the same directory owns it now.
    imported.retain(|dir_name| !accepted.contains_key(dir_name));
    accepted.retain(|dir_name, batch| {
        let plugin_dir = local_dir.join(dir_name);
        let refusal = blocked_by(&plugin_dir).or_else(|| {
            // A complete plugin is written into an unmarked directory only
            // when the directory is not the user's. One whose manifest names
            // this plugin is a mirror from a build that predates the marker,
            // holding an older version's files.
            let unproven = authoritative.contains(dir_name)
                && !has_mirror_marker(&plugin_dir)
                && !manifest_names_plugin(&plugin_dir, batch);
            unproven
                .then(|| foreign_files(&plugin_dir, dir_name, batch))
                .flatten()
        });
        let accepted = refusal.is_none();
        refusals.extend(refusal);
        accepted
    });

    MirrorPlan {
        accepted,
        authoritative,
        refusals,
        present,
        imported,
    }
}

/// Why `plugin_dir` cannot become a mirror: a symlink or a plain file is in
/// its place. A symlink is refused rather than followed: containment is
/// checked against the canonicalized directory, so a pre-planted link would
/// redirect the mirror outside `~/.cursor`.
fn blocked_by(plugin_dir: &std::path::Path) -> Option<String> {
    let meta = std::fs::symlink_metadata(plugin_dir).ok()?;
    if meta.file_type().is_symlink() {
        Some(format!(
            "Skipped plugin mirror {}: the path is a symlink, which would redirect the write \
             outside ~/.cursor",
            plugin_dir.display()
        ))
    } else if !meta.is_dir() {
        Some(format!(
            "Skipped plugin mirror {}: a file occupies the directory name; remove it to let sync \
             mirror this plugin",
            plugin_dir.display()
        ))
    } else {
        None
    }
}

/// Where `asset` goes inside its plugin mirror: Claude's `.claude-plugin/`
/// manifest directory becomes the `.cursor-plugin/` Cursor reads.
fn mirror_relative_path(asset: &PluginAsset) -> std::path::PathBuf {
    match asset.relative_path.strip_prefix(".claude-plugin") {
        Ok(rest) => std::path::PathBuf::from(".cursor-plugin").join(rest),
        Err(_) => asset.relative_path.clone(),
    }
}

/// Writes one asset and returns its destination when the mirror should keep it.
///
/// Per-asset failures become warnings and the batch continues: a single bad file
/// used to abort `write_plugin_assets` through `?`, which threw away the whole
/// report and failed again on every later sync. `owned` says whether the
/// directory carries the mirror marker; only then may a path in the asset's
/// way be deleted.
fn write_one_asset(
    plugin_dir: &std::path::Path,
    dir_name: &str,
    asset: &PluginAsset,
    owned: bool,
    report: &mut WriteReport,
) -> Option<std::path::PathBuf> {
    use crate::adapters::utils::{hash_content, is_path_contained};
    use crate::report::SkipReason;
    use std::fs;

    let relative = mirror_relative_path(asset);
    let dest = plugin_dir.join(&relative);

    if !is_path_contained(&dest, plugin_dir) {
        tracing::warn!(
            plugin = %dir_name,
            path = %asset.relative_path.display(),
            "Plugin asset path escapes plugins/local, skipping"
        );
        report.warnings.push(format!(
            "Skipped plugin asset escaping its plugin directory: {}/{}",
            dir_name,
            asset.relative_path.display()
        ));
        return None;
    }

    if let Err(e) = clear_conflicting_path(plugin_dir, &dest, owned) {
        tracing::warn!(
            plugin = %dir_name,
            path = %relative.display(),
            error = %e,
            "Could not clear the path a plugin asset now needs"
        );
        report.warnings.push(format!(
            "Skipped plugin asset {}/{}: could not clear the conflicting path: {e}",
            dir_name,
            relative.display()
        ));
        return None;
    }

    // Cursor reads plugin hooks in its own layout, not Claude's.
    let translated;
    let content: &[u8] = if relative == std::path::Path::new("hooks/hooks.json") {
        match hooks::plugin_hooks_for_cursor(&asset.content, plugin_dir) {
            Ok((bytes, warnings)) => {
                report
                    .warnings
                    .extend(warnings.into_iter().map(|w| format!("{dir_name}: {w}")));
                translated = bytes;
                &translated
            }
            Err(e) => {
                report.warnings.push(format!(
                    "{dir_name}: hooks/hooks.json could not be translated for Cursor ({e}), \
                     so it was copied unchanged and its hooks may not run"
                ));
                &asset.content
            }
        }
    } else {
        &asset.content
    };

    let existing = if dest.exists() {
        match fs::read(&dest) {
            Ok(bytes) => Some(bytes),
            Err(e) => {
                tracing::debug!(
                    path = %dest.display(),
                    error = %e,
                    "Could not read existing asset for comparison, will re-write"
                );
                None
            }
        }
    } else {
        None
    };
    let content_matches = existing
        .as_deref()
        .is_some_and(|bytes| hash_content(bytes) == hash_content(content));

    // The content hash says nothing about the mode, so an asset whose bytes are
    // unchanged but whose executable bit moved upstream must not take the
    // unchanged shortcut past the chmod below.
    if content_matches && exec_bit_matches(&dest, asset.executable) {
        report.skipped.push(SkipReason::Unchanged {
            item: format!("{}/{}", dir_name, relative.display()),
        });
        return Some(dest);
    }

    if !content_matches {
        if let Some(parent) = dest.parent() {
            if let Err(e) = crate::adapters::utils::create_dir_all(parent) {
                tracing::warn!(plugin = %dir_name, error = %e, "Could not create asset parent");
                report.warnings.push(format!(
                    "Skipped plugin asset {}/{}: {e}",
                    dir_name,
                    relative.display()
                ));
                return None;
            }
        }
        if let Err(e) = crate::adapters::utils::write_file(&dest, content) {
            tracing::warn!(plugin = %dir_name, error = %e, "Could not write plugin asset");
            report.warnings.push(format!(
                "Skipped plugin asset {}/{}: {e}",
                dir_name,
                relative.display()
            ));
            return None;
        }
    }

    if let Err(e) = apply_exec_bit(&dest, asset.executable) {
        tracing::warn!(plugin = %dir_name, error = %e, "Could not set plugin asset mode");
        report.warnings.push(format!(
            "Wrote {}/{} but could not set its executable bit: {e}",
            dir_name,
            relative.display()
        ));
    }

    tracing::debug!(
        plugin = %dir_name,
        path = %relative.display(),
        "Wrote plugin asset to Cursor plugins/local"
    );
    report.written += 1;
    Some(dest)
}

/// Stamps [`SYNCED_MARKER`](crate::adapters::utils::SYNCED_MARKER) into each
/// mirrored skill directory (one whose `SKILL.md` is in `kept`), as flat skill
/// copies get, and adds the marker to `kept` so the sweep leaves it.
fn mark_skill_dirs(
    plugin_dir: &std::path::Path,
    dir_name: &str,
    plugin: Option<&str>,
    kept: &mut std::collections::HashSet<std::path::PathBuf>,
    report: &mut WriteReport,
) {
    use crate::adapters::utils::{symlink_below, write_synced_marker, SYNCED_MARKER};

    let markers: Vec<std::path::PathBuf> = kept
        .iter()
        .filter(|dest| dest.file_name() == Some(std::ffi::OsStr::new("SKILL.md")))
        .filter_map(|skill| skill.parent().map(|dir| dir.join(SYNCED_MARKER)))
        .collect();
    for marker in markers {
        if symlink_below(plugin_dir, &marker).is_some() {
            report.warnings.push(format!(
                "{} is a symlink, so the skill directory in plugins/local/{dir_name} was not \
                 marked as a skrills copy",
                marker.display()
            ));
            continue;
        }
        if let Err(e) = write_synced_marker(&marker, plugin) {
            report.warnings.push(format!(
                "Could not mark {} as a skrills copy: {e}",
                marker.parent().unwrap_or(plugin_dir).display()
            ));
            // Left out of `kept`, one that is there would be swept.
            if !marker.exists() {
                continue;
            }
        }
        kept.insert(marker);
    }
}

/// Removes whatever sits where an asset now has to go.
///
/// A plugin version can turn `scripts/helper` from a file into a directory or
/// the reverse. Without this, `create_dir_all` or `fs::write` fails on that
/// asset on this run and on every run after it. In a directory skrills does
/// not own (`owned` false) whatever is in the way is the user's, so it is
/// refused instead of removed.
fn clear_conflicting_path(
    plugin_dir: &std::path::Path,
    dest: &std::path::Path,
    owned: bool,
) -> std::io::Result<()> {
    use std::fs;

    let refuse = |path: &std::path::Path| {
        Err(std::io::Error::other(format!(
            "{} is in the way and the directory has no {MIRROR_MARKER} marker, so it is left alone",
            path.display()
        )))
    };

    if let Ok(relative) = dest.strip_prefix(plugin_dir) {
        let components: Vec<_> = relative.components().collect();
        let mut walked = plugin_dir.to_path_buf();
        for component in components.iter().take(components.len().saturating_sub(1)) {
            walked.push(component);
            match fs::symlink_metadata(&walked) {
                Ok(meta) if meta.is_dir() => continue,
                Ok(_) if !owned => return refuse(&walked),
                // A file or a symlink: a symlinked parent would also steer the
                // write out of the plugin directory.
                Ok(_) => crate::adapters::utils::remove_file(&walked)?,
                // Nothing here yet, so nothing deeper can exist either.
                Err(_) => break,
            }
        }
    }

    match fs::symlink_metadata(dest) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) if !owned => refuse(dest),
        Ok(meta) if meta.is_dir() => crate::adapters::utils::remove_tree(dest),
        Ok(_) => crate::adapters::utils::remove_file(dest),
        Err(_) => Ok(()),
    }
}

/// Returns true when `dest`'s executable bits already match the asset.
#[cfg(unix)]
fn exec_bit_matches(dest: &std::path::Path, executable: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(dest)
        .map(|meta| (meta.permissions().mode() & 0o111 != 0) == executable)
        .unwrap_or(false)
}

#[cfg(not(unix))]
fn exec_bit_matches(_dest: &std::path::Path, _executable: bool) -> bool {
    true
}

/// Sets or clears `dest`'s executable bits to match the asset.
///
/// Only those three bits come from the asset; the rest of the mode is left as
/// the umask made it.
#[cfg(unix)]
fn apply_exec_bit(dest: &std::path::Path, executable: bool) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let current = std::fs::metadata(dest)?.permissions().mode();
    let desired = if executable {
        current | 0o111
    } else {
        current & !0o111
    };
    if desired != current {
        crate::adapters::utils::set_mode(dest, desired)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn apply_exec_bit(_dest: &std::path::Path, _executable: bool) -> std::io::Result<()> {
    Ok(())
}

/// Removes files under `plugin_dir` that this run neither wrote nor skipped.
///
/// The writer only ever added and overwrote, so a plugin upgrade that dropped or
/// renamed `skills/old/SKILL.md` left the old copy in the mirror and Cursor kept
/// loading a skill that no longer exists upstream.
fn sweep_unreferenced(
    plugin_dir: &std::path::Path,
    dir_name: &str,
    kept: &std::collections::HashSet<std::path::PathBuf>,
    report: &mut WriteReport,
) {
    use walkdir::WalkDir;

    let marker = plugin_dir.join(MIRROR_MARKER);
    let mut removed = 0usize;

    for entry in WalkDir::new(plugin_dir)
        .min_depth(1)
        .contents_first(true)
        .follow_links(false)
    {
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(plugin = %dir_name, error = %e, "Could not walk the plugin mirror");
                report.warnings.push(format!(
                    "Could not check plugins/local/{dir_name} for files the plugin no longer \
                     ships: {e}"
                ));
                continue;
            }
        };
        let path = entry.path();
        if path == marker {
            continue;
        }
        if entry.file_type().is_dir() {
            // `contents_first` means the directory is already empty if every file
            // under it went away with the upstream plugin.
            let _ = crate::adapters::utils::remove_dir(path);
            continue;
        }
        if kept.contains(path) {
            continue;
        }
        match crate::adapters::utils::remove_file(path) {
            // A dropped skill's marker is not a file the plugin shipped.
            Ok(()) if entry.file_name() == crate::adapters::utils::SYNCED_MARKER => {}
            Ok(()) => removed += 1,
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "Could not remove stale mirror file"
                );
                report.warnings.push(format!(
                    "Failed to remove {} which the plugin no longer ships: {e}",
                    path.display()
                ));
            }
        }
    }

    if removed > 0 {
        tracing::info!(plugin = %dir_name, removed, "Removed files the plugin no longer ships");
        report.warnings.push(format!(
            "Removed {removed} file(s) from plugins/local/{dir_name} that the plugin no longer \
             ships"
        ));
    }
}

/// Removes the `listed` files this run did not keep, then the directories that
/// leaves empty. With `keep_versions` nothing is removed and the files still on
/// disk are returned, so the next ledger keeps tracking them.
fn sweep_ledger(
    plugin_dir: &std::path::Path,
    dir_name: &str,
    listed: &[std::path::PathBuf],
    kept: &std::collections::HashSet<std::path::PathBuf>,
    keep_versions: bool,
    report: &mut WriteReport,
) -> Vec<std::path::PathBuf> {
    use std::fs;
    use std::path::Component;

    let mut carried = Vec::new();
    let mut removed = 0usize;
    for relative in listed {
        // A hand-edited ledger must not reach outside the plugin directory.
        if !relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            continue;
        }
        let path = plugin_dir.join(relative);
        if kept.contains(&path)
            || crate::adapters::utils::symlink_below(plugin_dir, &path).is_some()
            || !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file())
        {
            continue;
        }
        if keep_versions {
            carried.push(relative.clone());
            continue;
        }
        match crate::adapters::utils::remove_file(&path) {
            Ok(()) => {
                if path.file_name()
                    != Some(std::ffi::OsStr::new(crate::adapters::utils::SYNCED_MARKER))
                {
                    removed += 1;
                }
                for dir in path
                    .ancestors()
                    .skip(1)
                    .take_while(|dir| *dir != plugin_dir)
                {
                    if crate::adapters::utils::remove_dir(dir).is_err() {
                        break;
                    }
                }
            }
            Err(e) => report.warnings.push(format!(
                "Failed to remove {} which the plugin no longer ships: {e}",
                path.display()
            )),
        }
    }
    if removed > 0 {
        tracing::info!(plugin = %dir_name, removed, "Removed files the plugin no longer ships");
        report.warnings.push(format!(
            "Removed {removed} file(s) from plugins/local/{dir_name} that the plugin no longer \
             ships"
        ));
    }
    carried
}

/// Why an unmarked directory cannot become a managed mirror of `batch`.
///
/// An unmarked directory is either a mirror from a build that predates the
/// marker or a hand-made Cursor plugin that shares its name with a Claude
/// plugin. A legacy mirror holds only files the plugin ships, so it is adopted.
/// Anything else is left unmarked and nothing is written into it: stamping it
/// would let the next run sweep the user's own files out of it. An entry the
/// walk cannot read counts as foreign, since it may hold the user's files.
fn foreign_files(
    plugin_dir: &std::path::Path,
    dir_name: &str,
    batch: &[&PluginAsset],
) -> Option<String> {
    // The walk reports a directory that is not there as one it cannot read.
    if !plugin_dir.exists() {
        return None;
    }
    let shipped: std::collections::HashSet<PathBuf> = batch
        .iter()
        .map(|asset| plugin_dir.join(mirror_relative_path(asset)))
        .collect();
    let foreign = walkdir::WalkDir::new(plugin_dir)
        .min_depth(1)
        .follow_links(false)
        .into_iter()
        .filter(|entry| match entry {
            Ok(entry) => !entry.file_type().is_dir() && !shipped.contains(entry.path()),
            Err(_) => true,
        })
        .count();
    (foreign > 0).then(|| {
        format!(
            "plugins/local/{dir_name} has no {MIRROR_MARKER} marker and holds {foreign} file(s) \
             the plugin does not ship (or that could not be read), so sync left it untouched. If \
             the directory is yours, rename it; if it is an old mirror, delete it so sync can \
             manage it."
        )
    })
}

/// Lists the `plugins/local` directories carrying [`MIRROR_MARKER`], with one
/// warning per entry that could not be inspected.
fn marked_mirror_dirs(local_dir: &std::path::Path) -> (Vec<String>, Vec<String>) {
    use std::fs;

    let mut marked = Vec::new();
    let mut warnings = Vec::new();

    let entries = match fs::read_dir(local_dir) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!(
                path = %local_dir.display(),
                error = %e,
                "Could not read plugins/local for pruning"
            );
            warnings.push(format!(
                "Could not read {} for pruning: {e}",
                local_dir.display()
            ));
            return (marked, warnings);
        }
    };

    // Per-entry I/O errors used to be dropped with `.filter_map(|e| e.ok())`,
    // which produced a partial prune with no indication. The walk continues past
    // an unreadable entry because one of those should not block unrelated
    // plugins.
    for entry_result in entries {
        let entry = match entry_result {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(error = %e, "Failed to read plugins/local entry");
                warnings.push(format!(
                    "Skipped a plugins/local entry due to I/O error: {e} (pruning may be \
                     incomplete)"
                ));
                continue;
            }
        };
        let path = entry.path();
        // `file_type` does not follow links: a symlinked entry (a dev
        // checkout) is never a mirror, whatever its target holds.
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let name = match entry.file_name().into_string() {
            Ok(n) => n,
            Err(raw) => {
                tracing::warn!(?raw, "Skipping non-UTF-8 plugin directory");
                warnings.push(format!(
                    "Skipped non-UTF-8 plugins/local directory name: {raw:?}"
                ));
                continue;
            }
        };
        // An unmarked directory is either a plugin the user installed by hand or
        // a mirror from a build that predates the marker. Never delete it.
        if has_mirror_marker(&path) {
            marked.push(name);
        }
    }

    (marked, warnings)
}

/// Removes the mirrors of plugins that left the batch.
fn prune_stale_mirrors(
    local_dir: &std::path::Path,
    touched: &std::collections::HashSet<String>,
    unhooked: &mut Vec<String>,
    report: &mut WriteReport,
) {
    let (marked, warnings) = marked_mirror_dirs(local_dir);
    report.warnings.extend(warnings);

    for name in marked {
        if touched.contains(&name) {
            continue;
        }
        if prune_mirror(local_dir, &name, "stale plugin", report) {
            unhooked.push(name);
        }
    }
}

/// The action item for pruned mirrors whose hooks went with them. A Cursor
/// window or agent session keeps the hooks it registered when it started, so
/// until it restarts each of those hooks runs a script that is gone and fails
/// the tool call it guards.
fn restart_notice(unhooked: &[String]) -> Option<String> {
    (!unhooked.is_empty()).then(|| {
        format!(
            "Restart open Cursor windows and agent sessions: they still run the hooks of the \
             pruned plugin mirror(s) {}, whose scripts are gone, so those hooks fail until \
             the session restarts.",
            unhooked.join(", ")
        )
    })
}

/// Whether pruning the marked mirror `plugin_dir` would remove its
/// `hooks/hooks.json`: a mirror without a ledger goes whole, one with a
/// ledger loses only the files listed.
fn prune_would_take_hooks(plugin_dir: &std::path::Path) -> bool {
    let hooks = std::path::Path::new("hooks").join("hooks.json");
    plugin_dir.join(&hooks).is_file()
        && match read_ledger(plugin_dir) {
            Ok(None) => true,
            Ok(Some(listed)) => listed.contains(&hooks),
            Err(_) => false,
        }
}

/// Removes one marked mirror, `what` naming why in the report: only the files
/// its ledger lists, and the directory once nothing else is left in it. A
/// mirror from before the ledger is removed whole. Returns whether the
/// mirror's `hooks/hooks.json` was removed.
fn prune_mirror(
    local_dir: &std::path::Path,
    name: &str,
    what: &str,
    report: &mut WriteReport,
) -> bool {
    let path = local_dir.join(name);
    let hooks = path.join("hooks").join("hooks.json");
    let had_hooks = hooks.is_file();
    prune_mirror_files(&path, name, what, report);
    had_hooks && !hooks.exists()
}

fn prune_mirror_files(path: &std::path::Path, name: &str, what: &str, report: &mut WriteReport) {
    let ledger = match read_ledger(path) {
        Ok(ledger) => ledger,
        Err(e) => {
            report.warnings.push(unreadable_marker(
                name,
                &e,
                &format!("the {what} was not pruned"),
            ));
            return;
        }
    };
    if let Some(listed) = ledger {
        let none_kept = std::collections::HashSet::new();
        sweep_ledger(path, name, &listed, &none_kept, false, report);
        if let Err(e) = crate::adapters::utils::remove_file(&path.join(MIRROR_MARKER)) {
            report.warnings.push(format!(
                "Pruned {what} {name}, but could not remove {MIRROR_MARKER}: {e}; \
                 plugins/local/{name} was left"
            ));
            return;
        }
        if crate::adapters::utils::remove_dir(path).is_ok() {
            report.warnings.push(format!("Pruned {what}: {name}"));
        } else {
            report.warnings.push(format!(
                "Pruned {what} {name}; plugins/local/{name} still holds files sync did \
                 not write, so the directory was left"
            ));
        }
        return;
    }
    match crate::adapters::utils::remove_tree(path) {
        Ok(()) => {
            tracing::info!(plugin = %name, reason = what, "Pruned local plugin mirror");
            report.warnings.push(format!("Pruned {what}: {name}"));
        }
        Err(e) => {
            tracing::warn!(plugin = %name, reason = what, error = %e, "Failed to prune local plugin mirror");
            report
                .warnings
                .push(format!("Failed to prune {what} {name}: {e}"));
        }
    }
}

/// Tests of what the mirror records for a snapshot and how it treats its
/// marker. The adapter's behaviour tests are in `tests.rs`.
#[cfg(test)]
mod recorded_mirror_tests {
    use super::*;
    use crate::adapters::ClaudeAdapter;
    use crate::{SyncOrchestrator, SyncParams};

    fn put(path: &std::path::Path, body: &[u8]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    fn manifest(plugin: &str) -> PluginAsset {
        PluginAsset::new(
            plugin.to_string(),
            "market".to_string(),
            "1.0.0".to_string(),
            std::path::PathBuf::from(".claude-plugin/plugin.json"),
            format!("{{\"name\": \"{plugin}\"}}").into_bytes(),
            false,
        )
    }

    fn runner(executable: bool) -> PluginAsset {
        PluginAsset::new(
            "my-plugin".to_string(),
            "market".to_string(),
            "1.0.0".to_string(),
            std::path::PathBuf::from("bin/runner"),
            b"#!/bin/sh\n".to_vec(),
            executable,
        )
    }

    /// The paths each snapshot under `root` recorded, newest first, for a
    /// failure message that names the file rewritten on every run.
    fn recorded_paths(root: &std::path::Path) -> Vec<Vec<std::path::PathBuf>> {
        crate::snapshot::list(root)
            .unwrap()
            .iter()
            .map(|info| {
                crate::snapshot::read_manifest(&root.join(&info.name))
                    .unwrap()
                    .into_iter()
                    .map(|entry| entry.path)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn a_second_identical_sync_to_cursor_leaves_no_snapshot() {
        let tmp = tempfile::tempdir().unwrap();
        let (source, target, snaps) = (
            tmp.path().join("claude"),
            tmp.path().join("cursor"),
            tmp.path().join("snapshots"),
        );
        put(&source.join("commands/hello.md"), b"# Hello\n");
        put(
            &source.join("skills/alpha/SKILL.md"),
            b"---\nname: alpha\ndescription: A\n---\nBody\n",
        );
        let version = source.join("plugins/cache/market/my-plugin/1.0.0");
        put(
            &version.join(".claude-plugin/plugin.json"),
            b"{\"name\": \"my-plugin\"}",
        );
        put(&version.join("scripts/run.sh"), b"#!/bin/sh\n");
        put(
            &source.join("agents/rev.md"),
            b"---\nname: rev\ndescription: R\ntools: Read\n---\nBody\n",
        );
        put(&source.join("CLAUDE.md"), b"# Rules\n");
        put(
            &source.join(".claude.json"),
            b"{\"mcpServers\": {\"api\": {\"command\": \"/bin/api\", \"args\": [\"a\"]}}}",
        );
        put(
            &source.join("settings.json"),
            b"{\"model\": \"opus\", \"hooks\": {\"PreToolUse\": [{\"matcher\": \"Bash\", \
              \"hooks\": [{\"type\": \"command\", \"command\": \"echo\"}]}]}}",
        );
        let sync_once = || {
            let report = SyncOrchestrator::new(
                ClaudeAdapter::with_root(source.clone()),
                CursorAdapter::with_root(target.clone()),
            )
            .with_snapshot_root(Some(snaps.clone()))
            .sync(&SyncParams {
                full_plugin_mirror: true,
                ..Default::default()
            })
            .unwrap();
            assert!(report.success, "{report:?}");
        };

        sync_once();
        assert!(
            target
                .join("plugins/local/my-plugin")
                .join(MIRROR_MARKER)
                .is_file(),
            "the plugin must be mirrored for the marker to be stamped"
        );
        sync_once();

        assert_eq!(
            crate::snapshot::list(&snaps).unwrap().len(),
            1,
            "the second sync changed nothing, yet recorded {:?}",
            recorded_paths(&snaps)
        );
    }

    #[cfg(unix)]
    #[test]
    fn rollback_restores_an_exec_bit_a_mirror_sync_flipped_on_unchanged_content() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let snaps = tmp.path().join("snapshots");
        let adapter = CursorAdapter::with_root(tmp.path().join("cursor"));
        let dest = tmp.path().join("cursor/plugins/local/my-plugin/bin/runner");
        adapter
            .write_plugin_assets(&[manifest("my-plugin"), runner(true)])
            .unwrap();
        let mode =
            |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let before = mode(&dest);
        assert_ne!(before & 0o111, 0);

        {
            let _session = crate::snapshot::begin(&snaps).unwrap();
            adapter
                .write_plugin_assets(&[manifest("my-plugin"), runner(false)])
                .unwrap();
        }
        assert_eq!(mode(&dest) & 0o111, 0, "the sync clears the bit");
        crate::snapshot::rollback(&snaps, None).unwrap();

        assert_eq!(mode(&dest), before);
    }

    /// A marker that exists but cannot be read was taken for one written
    /// before the ledger, so the sweep removed every file the batch did not
    /// carry, including what the plugin's hooks wrote at run time.
    #[test]
    fn an_unreadable_marker_skips_the_sweep_with_a_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
        let plugin_dir = tmp.path().join("plugins/local/my-plugin");
        adapter
            .write_plugin_assets(&[manifest("my-plugin"), runner(false)])
            .unwrap();
        let runtime = plugin_dir.join("data/session.json");
        put(&runtime, b"{}");
        // Not UTF-8, so `read_to_string` fails though the file is there.
        std::fs::write(plugin_dir.join(MIRROR_MARKER), [0xff, 0xfe, 0x00]).unwrap();

        let report = adapter
            .write_plugin_assets(&[manifest("my-plugin"), runner(false)])
            .unwrap();

        assert!(runtime.exists(), "the sweep must not run: {report:?}");
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains(MIRROR_MARKER) && w.contains("my-plugin")),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn an_unreadable_marker_keeps_a_stale_mirror_with_a_warning() {
        let tmp = tempfile::tempdir().unwrap();
        let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
        let stale = tmp.path().join("plugins/local/gone");
        put(&stale.join("data/session.json"), b"{}");
        std::fs::write(stale.join(MIRROR_MARKER), [0xff, 0xfe, 0x00]).unwrap();

        let report = adapter
            .write_plugin_assets(&[manifest("my-plugin"), runner(false)])
            .unwrap();

        assert!(
            stale.join("data/session.json").exists(),
            "the stale mirror must not be pruned: {report:?}"
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains(MIRROR_MARKER) && w.contains("gone")),
            "{:?}",
            report.warnings
        );
    }

    #[test]
    fn a_preview_does_not_promise_to_prune_a_mirror_whose_marker_is_unreadable() {
        let tmp = tempfile::tempdir().unwrap();
        let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
        let stale = tmp.path().join("plugins/local/gone");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(stale.join(MIRROR_MARKER), [0xff, 0xfe, 0x00]).unwrap();

        let report = adapter
            .preview_plugin_assets(&[manifest("my-plugin"), runner(false)])
            .unwrap();

        assert!(
            !report.warnings.iter().any(|w| w.contains("Would prune")),
            "{:?}",
            report.warnings
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("gone") && w.contains("would not be pruned")),
            "{:?}",
            report.warnings
        );
    }

    /// The marker's removal error was dropped, and the warning that followed
    /// blamed files sync did not write.
    #[cfg(unix)]
    #[test]
    fn a_marker_that_cannot_be_removed_is_named_in_the_prune_warning() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
        let stale = tmp.path().join("plugins/local/gone");
        std::fs::create_dir_all(&stale).unwrap();
        std::fs::write(
            stale.join(MIRROR_MARKER),
            format!("{MIRROR_MARKER_BODY}\n{LEDGER_HEADING}\n"),
        )
        .unwrap();
        // A read-only directory refuses the unlink.
        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o500)).unwrap();

        let report = adapter
            .write_plugin_assets(&[manifest("my-plugin"), runner(false)])
            .unwrap();

        std::fs::set_permissions(&stale, std::fs::Permissions::from_mode(0o700)).unwrap();
        if !stale.join(MIRROR_MARKER).exists() {
            // Running as root ignores directory permissions; nothing to assert.
            return;
        }
        let expected = format!("could not remove {MIRROR_MARKER}");
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.contains("gone") && w.contains(&expected)),
            "{:?}",
            report.warnings
        );
    }
}
