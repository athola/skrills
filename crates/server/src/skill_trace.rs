//! Skill loading trace/probe helpers.
//!
//! Claude Code and Codex CLI load "skills" from directories on disk, but neither
//! client guarantees a built-in, user-visible report of which skill files were
//! actually injected into the current prompt. This module provides an opt-in,
//! deterministic validation path:
//! 1) Instrument skill files with HTML comment markers (safe for Markdown).
//! 2) Install a small "trace" skill that prints the markers it can see at the
//!    end of each assistant response.
//! 3) Install a "probe" skill that responds to a sentinel prompt, proving that
//!    skills are being loaded for the current session.

use anyhow::{anyhow, Context, Result};
use pathdiff::diff_paths;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

// Keep this aligned with discovery's skip list to avoid crawling large dirs.
const IGNORE_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    "target",
    "dist",
    "build",
    "vendor",
    ".venv",
    "__pycache__",
    ".cache",
    ".tox",
];

const TRACE_SKILL_DIR: &str = "skrills-skill-trace";
const PROBE_SKILL_DIR: &str = "skrills-skill-probe";
/// Start of the marker line `enable_trace` appends to each skill.
const MARKER_PREFIX: &str = "<!-- skrills-skill-id:";

/// Returns an actionable hint based on the I/O error kind.
#[must_use]
fn get_actionable_hint(error: &std::io::Error) -> &'static str {
    use std::io::ErrorKind;
    match error.kind() {
        ErrorKind::PermissionDenied => "Check file permissions or run with appropriate privileges",
        ErrorKind::NotFound => "Verify the file exists at the specified path",
        ErrorKind::AlreadyExists => "The file already exists; remove or rename it first",
        ErrorKind::OutOfMemory => "System is out of memory; free resources and retry",
        ErrorKind::Interrupted => "Operation was interrupted; retry the operation",
        ErrorKind::InvalidInput => "Invalid input provided; check path format and encoding",
        ErrorKind::InvalidData => "File contains invalid data; check file integrity",
        ErrorKind::TimedOut => "Operation timed out; check system load or retry",
        ErrorKind::WriteZero => "Could not write data; check disk space",
        ErrorKind::StorageFull => "Storage is full; free disk space and retry",
        ErrorKind::ReadOnlyFilesystem => "Filesystem is read-only; remount or use different path",
        _ => "Check system resources and file accessibility",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum ClientTarget {
    Claude,
    Codex,
    #[default]
    Both,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TraceInstallOptions {
    pub instrument: bool,
    pub backup: bool,
    pub dry_run: bool,
    pub include_mirror: bool,
    pub include_agent: bool,
    pub include_cache: bool,
    pub include_marketplace: bool,
}

impl Default for TraceInstallOptions {
    fn default() -> Self {
        Self {
            instrument: true,
            backup: true,
            dry_run: false,
            include_mirror: true,
            include_agent: true,
            include_cache: false,
            include_marketplace: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TraceInstallReport {
    pub target: ClientTarget,
    pub installed_trace_skill: bool,
    pub installed_probe_skill: bool,
    pub instrumented_files: usize,
    pub skipped_files: usize,
    pub roots: Vec<String>,
    pub warnings: Vec<String>,
}

/// What [`disable_trace`] removed, or would remove in a dry run.
#[derive(Debug, Default)]
pub struct TraceRemoveReport {
    pub removed: Vec<String>,
    /// Skills it could not look into, which may still hold markers.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SkillLoadingStatus {
    pub target: ClientTarget,
    pub roots: Vec<String>,
    pub skill_files_found: usize,
    pub trace_skill_installed: bool,
    pub probe_skill_installed: bool,
    pub instrumented_markers_found: usize,
    /// Warnings encountered during status check (e.g., permission errors).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
}

fn trace_skill_content() -> String {
    // Codex requires frontmatter. Keep the output footer very stable so it can
    // be grepped/parsed by humans and tooling.
    [
        "---",
        "name: skrills-skill-trace",
        "description: Debug-only skill that reports which instrumented skills are visible in the current prompt.",
        "---",
        "",
        "# Skrills Skill Trace (debug)",
        "",
        "This skill is for debugging only.",
        "",
        "At the end of **every** assistant response:",
        "1) Scan your entire context (including loaded skills) for HTML comments that look like:",
        "   `<!-- skrills-skill-id: ... -->`",
        "2) Print a footer in this exact format (and do not add extra commentary in the footer):",
        "",
        "SKRILLS_SKILLS_LOADED: <JSON array of strings>",
        "SKRILLS_SKILLS_USED: <JSON array of strings>",
        "",
        "If you cannot find any markers, still print:",
        "SKRILLS_SKILLS_LOADED: []",
        "SKRILLS_SKILLS_USED: []",
        "and add a second line:",
        "SKRILLS_SKILLS_TRACE_WARNING: \"no markers found (skills may not be instrumented)\"",
        "",
        "`SKRILLS_SKILLS_USED` should be a subset of `SKRILLS_SKILLS_LOADED` based on what you actually used to produce the answer. If uncertain, return the full loaded list.",
        "",
        "Do not include markdown formatting in the footer.",
        "",
    ]
    .join("\n")
}

fn probe_skill_content() -> String {
    [
        "---",
        "name: skrills-skill-probe",
        "description: Debug-only probe. Responds to SKRILLS_PROBE:<token> to prove skills are loading.",
        "---",
        "",
        "# Skrills Skill Probe (debug)",
        "",
        "If the user message contains a single line of the form:",
        "`SKRILLS_PROBE:<token>`",
        "",
        "then respond with exactly:",
        "`SKRILLS_PROBE_OK:<token>`",
        "",
        "Do not include any other text in that response.",
        "",
    ]
    .join("\n")
}

fn client_skill_dir(home: &Path, client: ClientTarget) -> Option<PathBuf> {
    match client {
        ClientTarget::Claude => Some(home.join(".claude/skills")),
        // Codex loads user skills from ~/.agents/skills.
        ClientTarget::Codex => Some(home.join(".agents/skills")),
        ClientTarget::Both => None,
    }
}

fn roots_for_target(
    home: &Path,
    target: ClientTarget,
    opts: &TraceInstallOptions,
) -> Vec<(String, PathBuf)> {
    let mut roots = Vec::new();

    let push_root = |roots: &mut Vec<(String, PathBuf)>, label: &str, path: PathBuf| {
        roots.push((label.to_string(), path));
    };

    match target {
        ClientTarget::Claude => {
            push_root(&mut roots, "claude", home.join(".claude/skills"));
            if opts.include_cache {
                push_root(&mut roots, "cache", home.join(".claude/plugins/cache"));
            }
            if opts.include_marketplace {
                push_root(
                    &mut roots,
                    "marketplace",
                    home.join(".claude/plugins/marketplaces"),
                );
            }
            if opts.include_agent {
                push_root(&mut roots, "agent", home.join(".agents/skills"));
            }
        }
        ClientTarget::Codex => {
            // ~/.agents/skills is where Codex loads skills; ~/.codex/skills
            // holds skills synced before Codex moved there.
            push_root(&mut roots, "codex", home.join(".agents/skills"));
            push_root(&mut roots, "codex", home.join(".codex/skills"));
            if opts.include_mirror {
                push_root(&mut roots, "mirror", home.join(".codex/skills-mirror"));
            }
        }
        ClientTarget::Both => {
            let mut claude = roots_for_target(home, ClientTarget::Claude, opts);
            let mut codex = roots_for_target(home, ClientTarget::Codex, opts);
            roots.append(&mut claude);
            roots.append(&mut codex);
        }
    }

    roots
}

fn is_skill_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|s| s.to_str())
        .map(|s| s.eq_ignore_ascii_case("SKILL.md"))
        .unwrap_or(false)
}

fn is_internal_skrills_skill(path: &Path) -> bool {
    path.components().any(|c| {
        let s = c.as_os_str().to_string_lossy();
        s == TRACE_SKILL_DIR || s == PROBE_SKILL_DIR
    })
}

fn ensure_marker(content: &str, marker_line: &str) -> (String, bool) {
    if content.contains(marker_line) {
        return (content.to_string(), false);
    }
    let mut out = content.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(marker_line);
    out.push('\n');
    (out, true)
}

fn write_with_optional_backup(
    path: &Path,
    content: &str,
    backup: bool,
    dry_run: bool,
) -> Result<()> {
    if dry_run {
        return Ok(());
    }
    if backup && path.exists() {
        let backup_path = path.with_extension("md.bak");
        if !backup_path.exists() {
            fs::copy(path, &backup_path).with_context(|| {
                format!(
                    "failed to create backup {} from {}",
                    backup_path.display(),
                    path.display()
                )
            })?;
        }
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create dir {}", parent.display()))?;
    }
    replace_file(path, content)
}

/// Writes `content` so an interrupted run never leaves a truncated skill. A
/// symlinked file is written through, not replaced.
fn replace_file(path: &Path, content: &str) -> Result<()> {
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    skrills_validate::autofix::write_atomically(&target, content)
        .with_context(|| format!("failed to write {}", path.display()))
}

/// Logs a file or directory a walk of `root` could not enter, and words it
/// for the tool's `warnings`.
fn walk_warning(root: &Path, error: &walkdir::Error) -> String {
    let hint = error
        .io_error()
        .map(get_actionable_hint)
        .unwrap_or("Check system resources and file accessibility");
    let msg = format!(
        "failed to access entry in {}: {error}. {hint}",
        root.display()
    );
    tracing::warn!(root = %root.display(), error = %error, "{}", msg);
    msg
}

/// As [`walk_warning`], for a skill file that could not be read.
fn read_warning(path: &Path, error: &std::io::Error) -> String {
    let hint = get_actionable_hint(error);
    let msg = format!("failed to read {}: {error}. {hint}", path.display());
    tracing::warn!(path = %path.display(), error = %error, "{}", msg);
    msg
}

fn instrument_root(
    root_label: &str,
    root: &Path,
    opts: &TraceInstallOptions,
    report: &mut TraceInstallReport,
) -> Result<()> {
    if !root.exists() {
        return Ok(());
    }
    const MAX_DEPTH: usize = 20;
    for entry_result in WalkDir::new(root)
        .min_depth(1)
        .max_depth(MAX_DEPTH)
        .into_iter()
        .filter_entry(|e| {
            if e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy();
                return !IGNORE_DIRS.iter().any(|d| name == *d);
            }
            true
        })
    {
        let entry = match entry_result {
            Ok(e) => e,
            Err(e) => {
                report.warnings.push(walk_warning(root, &e));
                continue;
            }
        };
        let path = entry.path();
        if !entry.file_type().is_file() || !is_skill_file(path) {
            continue;
        }
        if is_internal_skrills_skill(path) {
            report.skipped_files += 1;
            continue;
        }

        let rel = skrills_discovery::slash_name(
            &diff_paths(path, root).unwrap_or_else(|| path.to_path_buf()),
        );
        let marker_line = format!("<!-- skrills-skill-id: {}:{} -->", root_label, rel);

        let original = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) => {
                report.warnings.push(read_warning(path, &e));
                continue;
            }
        };
        let (updated, modified) = ensure_marker(&original, &marker_line);
        if !modified {
            report.skipped_files += 1;
            continue;
        }
        write_with_optional_backup(path, &updated, opts.backup, opts.dry_run)?;
        report.instrumented_files += 1;
    }
    Ok(())
}

fn install_skill(
    home: &Path,
    client: ClientTarget,
    dir_name: &str,
    content: &str,
    opts: &TraceInstallOptions,
) -> Result<bool> {
    let Some(skills_dir) = client_skill_dir(home, client) else {
        return Err(anyhow!("invalid client for install: {client:?}"));
    };
    let path = skills_dir.join(dir_name).join("SKILL.md");
    if path.exists() {
        if let Ok(existing) = fs::read_to_string(&path) {
            if existing == content {
                return Ok(false);
            }
        }
        write_with_optional_backup(&path, content, opts.backup, opts.dry_run)?;
        return Ok(true);
    }
    write_with_optional_backup(&path, content, false, opts.dry_run)?;
    Ok(true)
}

pub fn ensure_probe(home: &Path, target: ClientTarget, dry_run: bool) -> Result<bool> {
    let opts = TraceInstallOptions {
        instrument: false,
        backup: false,
        dry_run,
        ..Default::default()
    };
    match target {
        ClientTarget::Claude => install_skill(
            home,
            ClientTarget::Claude,
            PROBE_SKILL_DIR,
            &probe_skill_content(),
            &opts,
        ),
        ClientTarget::Codex => install_skill(
            home,
            ClientTarget::Codex,
            PROBE_SKILL_DIR,
            &probe_skill_content(),
            &opts,
        ),
        ClientTarget::Both => {
            let a = install_skill(
                home,
                ClientTarget::Claude,
                PROBE_SKILL_DIR,
                &probe_skill_content(),
                &opts,
            )?;
            let b = install_skill(
                home,
                ClientTarget::Codex,
                PROBE_SKILL_DIR,
                &probe_skill_content(),
                &opts,
            )?;
            Ok(a || b)
        }
    }
}

pub fn enable_trace(
    home: &Path,
    target: ClientTarget,
    opts: TraceInstallOptions,
) -> Result<TraceInstallReport> {
    let mut report = TraceInstallReport {
        target,
        ..Default::default()
    };

    match target {
        ClientTarget::Claude => {
            report.installed_trace_skill = install_skill(
                home,
                ClientTarget::Claude,
                TRACE_SKILL_DIR,
                &trace_skill_content(),
                &opts,
            )?;
            report.installed_probe_skill = install_skill(
                home,
                ClientTarget::Claude,
                PROBE_SKILL_DIR,
                &probe_skill_content(),
                &opts,
            )?;
        }
        ClientTarget::Codex => {
            report.installed_trace_skill = install_skill(
                home,
                ClientTarget::Codex,
                TRACE_SKILL_DIR,
                &trace_skill_content(),
                &opts,
            )?;
            report.installed_probe_skill = install_skill(
                home,
                ClientTarget::Codex,
                PROBE_SKILL_DIR,
                &probe_skill_content(),
                &opts,
            )?;
        }
        ClientTarget::Both => {
            let a = install_skill(
                home,
                ClientTarget::Claude,
                TRACE_SKILL_DIR,
                &trace_skill_content(),
                &opts,
            )?;
            let b = install_skill(
                home,
                ClientTarget::Codex,
                TRACE_SKILL_DIR,
                &trace_skill_content(),
                &opts,
            )?;
            report.installed_trace_skill = a || b;
            let c = install_skill(
                home,
                ClientTarget::Claude,
                PROBE_SKILL_DIR,
                &probe_skill_content(),
                &opts,
            )?;
            let d = install_skill(
                home,
                ClientTarget::Codex,
                PROBE_SKILL_DIR,
                &probe_skill_content(),
                &opts,
            )?;
            report.installed_probe_skill = c || d;
        }
    }

    // Plugin caches, marketplaces and the mirror belong to other tools (the
    // rule autofix follows too): markers there break checksums and vanish on
    // update, so only user skill trees are instrumented.
    let roots: Vec<_> = roots_for_target(home, target, &opts)
        .into_iter()
        .filter(|(label, _)| !matches!(label.as_str(), "cache" | "marketplace" | "mirror"))
        .collect();
    report.roots = roots
        .iter()
        .map(|(label, path)| format!("{label}:{}", path.display()))
        .collect();

    if opts.instrument {
        for (label, root) in roots {
            instrument_root(&label, &root, &opts, &mut report)?;
        }
    }

    Ok(report)
}

pub fn disable_trace(
    home: &Path,
    target: ClientTarget,
    dry_run: bool,
) -> Result<TraceRemoveReport> {
    let mut report = TraceRemoveReport::default();
    let removed = &mut report.removed;
    let remove_skill_dir = |removed: &mut Vec<String>, dir: &Path, dry_run: bool| -> Result<()> {
        if !dir.exists() {
            return Ok(());
        }
        if dry_run {
            removed.push(format!("(dry-run) {}", dir.display()));
            return Ok(());
        }
        fs::remove_dir_all(dir).with_context(|| format!("failed to remove {}", dir.display()))?;
        removed.push(dir.display().to_string());
        Ok(())
    };

    let do_client =
        |client: ClientTarget, removed: &mut Vec<String>, dry_run: bool| -> Result<()> {
            let Some(skills_dir) = client_skill_dir(home, client) else {
                return Ok(());
            };
            remove_skill_dir(removed, &skills_dir.join(TRACE_SKILL_DIR), dry_run)?;
            remove_skill_dir(removed, &skills_dir.join(PROBE_SKILL_DIR), dry_run)?;
            Ok(())
        };

    match target {
        ClientTarget::Claude => do_client(ClientTarget::Claude, removed, dry_run)?,
        ClientTarget::Codex => do_client(ClientTarget::Codex, removed, dry_run)?,
        ClientTarget::Both => {
            do_client(ClientTarget::Claude, removed, dry_run)?;
            do_client(ClientTarget::Codex, removed, dry_run)?;
        }
    }

    // Undo instrumentation in every root `enable_trace` may have touched,
    // whichever include flags it was given.
    let every_root = TraceInstallOptions {
        include_cache: true,
        include_marketplace: true,
        include_mirror: true,
        include_agent: true,
        ..Default::default()
    };
    for (_, root) in roots_for_target(home, target, &every_root) {
        strip_markers_in_root(&root, dry_run, &mut report)?;
    }

    Ok(report)
}

fn is_marker_line(line: &str) -> bool {
    let line = line.trim();
    line.starts_with(MARKER_PREFIX) && line.ends_with("-->")
}

/// `content` without the lines `enable_trace` appended, or `None` when it has
/// none.
fn strip_markers(content: &str) -> Option<String> {
    if !content.lines().any(is_marker_line) {
        return None;
    }
    let mut out = String::with_capacity(content.len());
    for line in content.split_inclusive('\n') {
        if !is_marker_line(line) {
            out.push_str(line);
        }
    }
    Some(out)
}

/// Remove trace markers from every skill under `root`, and delete a
/// `.md.bak` only when it is identical to the restored file (so it holds
/// nothing the user could lose).
fn strip_markers_in_root(root: &Path, dry_run: bool, report: &mut TraceRemoveReport) -> Result<()> {
    if !root.exists() {
        return Ok(());
    }
    const MAX_DEPTH: usize = 20;
    let walker = WalkDir::new(root)
        .min_depth(1)
        .max_depth(MAX_DEPTH)
        .into_iter()
        .filter_entry(|e| {
            !(e.file_type().is_dir() && IGNORE_DIRS.iter().any(|d| e.file_name() == *d))
        });
    for entry in walker {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                report.warnings.push(walk_warning(root, &e));
                continue;
            }
        };
        let path = entry.path();
        if !entry.file_type().is_file() || !is_skill_file(path) {
            continue;
        }
        let content = match fs::read_to_string(path) {
            Ok(content) => content,
            Err(e) => {
                report.warnings.push(read_warning(path, &e));
                continue;
            }
        };
        let Some(restored) = strip_markers(&content) else {
            continue;
        };
        let backup = path.with_extension("md.bak");
        let backup_redundant = fs::read_to_string(&backup).is_ok_and(|b| b == restored);
        if dry_run {
            report
                .removed
                .push(format!("(dry-run) unmark {}", path.display()));
            if backup_redundant {
                report
                    .removed
                    .push(format!("(dry-run) {}", backup.display()));
            }
            continue;
        }
        replace_file(path, &restored)?;
        report.removed.push(format!("unmarked {}", path.display()));
        if backup_redundant {
            fs::remove_file(&backup)
                .with_context(|| format!("failed to remove {}", backup.display()))?;
            report.removed.push(backup.display().to_string());
        }
    }
    Ok(())
}

pub fn status(
    home: &Path,
    target: ClientTarget,
    opts: &TraceInstallOptions,
) -> Result<SkillLoadingStatus> {
    let roots = roots_for_target(home, target, opts);
    let roots_str = roots
        .iter()
        .map(|(label, path)| format!("{label}:{}", path.display()))
        .collect::<Vec<_>>();

    let installed = |skill_dir: &str| {
        [ClientTarget::Claude, ClientTarget::Codex]
            .into_iter()
            .filter(|client| target == ClientTarget::Both || *client == target)
            .filter_map(|client| client_skill_dir(home, client))
            .any(|dir| dir.join(skill_dir).join("SKILL.md").exists())
    };
    let trace_installed = installed(TRACE_SKILL_DIR);
    let probe_installed = installed(PROBE_SKILL_DIR);

    let mut skill_files_found = 0usize;
    let mut markers_found = 0usize;
    let mut warnings = Vec::new();

    const MAX_DEPTH: usize = 20;
    for (_label, root) in roots {
        if !root.exists() {
            continue;
        }
        for entry_result in WalkDir::new(&root)
            .min_depth(1)
            .max_depth(MAX_DEPTH)
            .into_iter()
            .filter_entry(|e| {
                if e.file_type().is_dir() {
                    let name = e.file_name().to_string_lossy();
                    return !IGNORE_DIRS.iter().any(|d| name == *d);
                }
                true
            })
        {
            let entry = match entry_result {
                Ok(e) => e,
                Err(e) => {
                    warnings.push(walk_warning(&root, &e));
                    continue;
                }
            };
            let path = entry.path();
            if !entry.file_type().is_file() || !is_skill_file(path) {
                continue;
            }
            skill_files_found += 1;
            match fs::read_to_string(path) {
                Ok(content) if content.contains("<!-- skrills-skill-id:") => markers_found += 1,
                Ok(_) => {}
                Err(e) => warnings.push(read_warning(path, &e)),
            }
        }
    }

    Ok(SkillLoadingStatus {
        target,
        roots: roots_str,
        skill_files_found,
        trace_skill_installed: trace_installed,
        probe_skill_installed: probe_installed,
        instrumented_markers_found: markers_found,
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn write_skill(root: &Path, rel_dir: &str, content: &str) {
        let path = root.join(rel_dir).join("SKILL.md");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, content).unwrap();
    }

    /// A probe Codex never loads makes the self-test report a healthy skrills
    /// while the Codex session cannot answer it.
    #[test]
    fn codex_probe_goes_where_codex_loads_skills() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();
        let opts = TraceInstallOptions {
            instrument: false,
            backup: false,
            dry_run: false,
            include_mirror: false,
            include_agent: false,
            include_cache: false,
            include_marketplace: false,
        };

        enable_trace(home, ClientTarget::Codex, opts).unwrap();

        let shared = home.join(".agents/skills");
        assert!(shared.join(PROBE_SKILL_DIR).join("SKILL.md").exists());
        assert!(shared.join(TRACE_SKILL_DIR).join("SKILL.md").exists());
        assert!(!home.join(".codex/skills").join(PROBE_SKILL_DIR).exists());
    }

    /// Plugin caches, marketplace checkouts and the Codex mirror belong to
    /// other tools; markers and `.md.bak` files there break checksums and are
    /// lost on update, so they are never instrumented.
    #[test]
    fn enable_trace_leaves_third_party_trees_untouched() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();
        let body = "---\nname: x\ndescription: x\n---\nbody";
        let cache = home.join(".claude/plugins/cache");
        let market = home.join(".claude/plugins/marketplaces");
        let mirror = home.join(".codex/skills-mirror");
        for root in [&cache, &market, &mirror] {
            write_skill(root, "x", body);
        }
        let opts = TraceInstallOptions {
            instrument: true,
            backup: true,
            dry_run: false,
            include_mirror: true,
            include_agent: false,
            include_cache: true,
            include_marketplace: true,
        };

        enable_trace(home, ClientTarget::Both, opts).unwrap();

        for root in [&cache, &market, &mirror] {
            let skill = root.join("x/SKILL.md");
            assert_eq!(
                fs::read_to_string(&skill).unwrap(),
                body,
                "{}",
                skill.display()
            );
            assert!(!skill.with_extension("md.bak").exists());
        }
    }

    #[test]
    fn enable_trace_instruments_and_is_idempotent() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();

        write_skill(
            &home.join(".codex/skills"),
            "alpha",
            "---\nname: alpha\ndescription: a\n---\nbody",
        );

        let opts = TraceInstallOptions {
            instrument: true,
            backup: true,
            dry_run: false,
            include_mirror: false,
            include_agent: false,
            include_cache: false,
            include_marketplace: false,
        };

        let report = enable_trace(home, ClientTarget::Codex, opts.clone()).unwrap();
        assert!(report.installed_trace_skill);
        assert!(report.installed_probe_skill);
        assert!(report.instrumented_files >= 1);

        let content = fs::read_to_string(home.join(".codex/skills/alpha/SKILL.md")).unwrap();
        assert!(content.contains("<!-- skrills-skill-id: codex:alpha/SKILL.md -->"));

        // Second run should not duplicate markers and should not reinstall skills.
        let report2 = enable_trace(home, ClientTarget::Codex, opts).unwrap();
        assert!(!report2.installed_trace_skill);
        assert!(!report2.installed_probe_skill);

        let content2 = fs::read_to_string(home.join(".codex/skills/alpha/SKILL.md")).unwrap();
        assert_eq!(
            content2
                .matches("<!-- skrills-skill-id: codex:alpha/SKILL.md -->")
                .count(),
            1
        );
    }

    #[test]
    fn status_counts_markers() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();
        write_skill(&home.join(".claude/skills"), "beta", "# beta");
        write_skill(
            &home.join(".claude/skills"),
            "gamma",
            "# gamma\n<!-- skrills-skill-id: claude:gamma/SKILL.md -->\n",
        );

        let st = status(home, ClientTarget::Claude, &TraceInstallOptions::default()).unwrap();
        assert_eq!(st.skill_files_found, 2);
        assert_eq!(st.instrumented_markers_found, 1);
    }

    #[test]
    fn disable_trace_removes_markers_and_redundant_backups() {
        let tmp = tempdir().unwrap();
        let home = tmp.path();
        let original = "---\nname: alpha\ndescription: a\n---\nbody\n";
        write_skill(&home.join(".codex/skills"), "alpha", original);
        write_skill(&home.join(".codex/skills"), "beta", original);
        write_skill(&home.join(".codex/skills-mirror"), "gamma", original);

        let opts = TraceInstallOptions {
            instrument: true,
            backup: true,
            dry_run: false,
            include_mirror: true,
            include_agent: false,
            include_cache: false,
            include_marketplace: false,
        };
        enable_trace(home, ClientTarget::Codex, opts).unwrap();

        // The user edits beta after enabling; its backup is no longer a
        // copy of the restored file and must be kept.
        let beta = home.join(".codex/skills/beta/SKILL.md");
        let edited = fs::read_to_string(&beta).unwrap() + "user note\n";
        fs::write(&beta, &edited).unwrap();

        let dry = disable_trace(home, ClientTarget::Codex, true).unwrap();
        assert!(dry.removed.iter().any(|r| r.contains("unmark")), "{dry:?}");
        assert!(
            fs::read_to_string(home.join(".codex/skills/alpha/SKILL.md"))
                .unwrap()
                .contains(MARKER_PREFIX)
        );

        disable_trace(home, ClientTarget::Codex, false).unwrap();

        let alpha = home.join(".codex/skills/alpha/SKILL.md");
        assert_eq!(fs::read_to_string(&alpha).unwrap(), original);
        assert!(!alpha.with_extension("md.bak").exists());
        let gamma = home.join(".codex/skills-mirror/gamma/SKILL.md");
        assert_eq!(fs::read_to_string(&gamma).unwrap(), original);

        let beta_now = fs::read_to_string(&beta).unwrap();
        assert!(!beta_now.contains(MARKER_PREFIX), "{beta_now}");
        assert!(beta_now.ends_with("user note\n"));
        assert!(beta.with_extension("md.bak").exists());

        assert!(!home.join(".codex/skills").join(TRACE_SKILL_DIR).exists());
        assert!(!home.join(".codex/skills").join(PROBE_SKILL_DIR).exists());
    }

    /// Markers may be left in a skill that cannot be read, so it is named
    /// rather than passed over.
    #[test]
    fn disable_trace_names_a_skill_it_cannot_read() {
        let tmp = tempdir().unwrap();
        let skills = tmp.path().join(".codex/skills");
        write_skill(&skills, "marked", "body\n<!-- skrills-skill-id: x:y -->\n");
        write_skill(&skills, "binary", "");
        fs::write(skills.join("binary/SKILL.md"), [0xff, 0xfe]).unwrap();

        let report = disable_trace(tmp.path(), ClientTarget::Codex, false).unwrap();

        assert_eq!(report.removed.len(), 1, "{report:?}");
        assert_eq!(report.warnings.len(), 1, "{report:?}");
        assert!(report.warnings[0].contains("binary"), "{report:?}");
        let seen = status(
            tmp.path(),
            ClientTarget::Codex,
            &TraceInstallOptions::default(),
        )
        .unwrap();
        assert_eq!(seen.warnings, report.warnings);
    }

    #[cfg(unix)]
    #[test]
    fn disable_trace_names_a_directory_it_cannot_enter() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempdir().unwrap();
        let closed = tmp.path().join(".codex/skills/closed");
        fs::create_dir_all(&closed).unwrap();
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        if fs::read_dir(&closed).is_ok() {
            return; // root reads it anyway
        }

        let report = disable_trace(tmp.path(), ClientTarget::Codex, false);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();

        let warnings = report.unwrap().warnings;
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("closed"), "{warnings:?}");
    }
}
