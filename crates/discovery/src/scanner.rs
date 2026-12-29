use crate::types::{
    parse_source_key, DuplicateInfo, RuleCategory, RuleMeta, SkillMeta, SkillRoot, SkillSource,
};
use crate::Result;
use anyhow::Context;
use blake2::digest::consts::U32;
use blake2::{Blake2b, Digest};
use pathdiff::diff_paths;
use rayon::prelude::*;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Default maximum depth for skill discovery.
pub const DEFAULT_MAX_DEPTH: usize = 20;

/// Skill files larger than this are hashed from their stat alone, and only
/// their first `FRONTMATTER_PREFIX_BYTES` are read for frontmatter. Discovery
/// runs on every rescan across rayon threads, so a huge file in a plugin
/// cache would otherwise cost its size once per thread, twice.
const MAX_SKILL_FILE_BYTES: u64 = 1024 * 1024;
/// How much of a skill file is read to find its frontmatter.
const FRONTMATTER_PREFIX_BYTES: u64 = 64 * 1024;
/// Rule files larger than this are skipped.
const MAX_RULE_FILE_BYTES: u64 = 1024 * 1024;

// Common heavy directories to skip during discovery to reduce first-run latency.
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

/// Returns the default skill source priority.
pub fn default_priority() -> Vec<SkillSource> {
    vec![
        SkillSource::Codex,
        SkillSource::Mirror,
        SkillSource::Claude,
        SkillSource::Copilot,
        SkillSource::Cursor,
        SkillSource::Marketplace,
        SkillSource::Cache,
        SkillSource::Agent,
    ]
}

/// Returns labels for default skill sources.
pub fn priority_labels() -> Vec<String> {
    priority_labels_and_rank_map().0
}

/// Returns labels and a rank map for default skill sources.
pub fn priority_labels_and_rank_map() -> (Vec<String>, serde_json::Map<String, serde_json::Value>) {
    let labels = default_priority()
        .into_iter()
        .map(|s| s.label())
        .collect::<Vec<_>>();
    let rank_map = serde_json::Map::from_iter(
        labels
            .iter()
            .enumerate()
            .map(|(i, s)| (s.clone(), serde_json::json!(i + 1))),
    );
    (labels, rank_map)
}

/// Loads and parses priority override settings.
pub fn load_priority_override(
    settings: &dyn Fn() -> Result<Option<Vec<String>>>,
) -> Result<Option<Vec<SkillSource>>> {
    let Some(list) = settings()? else {
        return Ok(None);
    };
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for key in list {
        if let Some(src) = parse_source_key(&key) {
            if seen.insert(src.label()) {
                out.push(src);
            }
        }
    }
    if out.is_empty() {
        Ok(None)
    } else {
        Ok(Some(out))
    }
}

/// Checks if a `DirEntry` is a `SKILL.md` file.
///
/// This is the one rule skill discovery uses to recognise a skill file, so a
/// caller that walks a tree itself should use it rather than a copy.
pub fn is_skill_file(entry: &walkdir::DirEntry) -> bool {
    entry.file_type().is_file() && entry.file_name() == "SKILL.md"
}

/// Checks if a `DirEntry` is a Cursor rule file (`.mdc` or `.md` in a rules directory).
fn is_cursor_rule_file(entry: &walkdir::DirEntry) -> bool {
    if !entry.file_type().is_file() {
        return false;
    }
    let ext = entry
        .path()
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    ext == "mdc" || ext == "md"
}

/// Checks if a `DirEntry` is an agent file (any markdown under an `agents`
/// directory that is `root` itself or lies below it).
///
/// Components above `root` do not count: a root that lives under some
/// `~/code/agents/` would otherwise list every README as an agent.
fn is_agent_file(entry: &walkdir::DirEntry, root: &Path) -> bool {
    if !entry.file_type().is_file() {
        return false;
    }
    if entry.path().extension().is_none_or(|ext| ext != "md") {
        return false;
    }
    if root.file_name().is_some_and(|n| n == "agents") {
        return true;
    }
    let relative = entry.path().strip_prefix(root).unwrap_or(entry.path());
    relative
        .ancestors()
        .any(|p| p.file_name().is_some_and(|n| n == "agents"))
}

/// A path as a skill or agent name: names are matched, split and put in
/// `skill://` URIs by `/`, which Windows paths do not use.
pub fn slash_name(path: &Path) -> String {
    path.to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/")
}

/// True for a Cursor rules root (`.cursor/rules`). Other Cursor roots, such
/// as `~/.cursor/skills`, hold `SKILL.md` files like every other root.
fn is_cursor_rules_root(root_cfg: &SkillRoot) -> bool {
    root_cfg.source == SkillSource::Cursor
        && root_cfg.root.file_name().is_some_and(|n| n == "rules")
}

/// Whether the walk descends into directory `entry` named `name`.
///
/// Heavy build and dependency dirs are skipped, unless the dir directly holds
/// a `SKILL.md`: a skill may well be called `build` or `vendor`.
fn descend_into_dir(entry: &walkdir::DirEntry, name: &str) -> bool {
    !IGNORE_DIRS.contains(&name) || entry.path().join("SKILL.md").is_file()
}

type Blake2b256 = Blake2b<U32>;

/// Computes the BLAKE2b-256 hash of a file.
fn file_hash(path: &Path) -> Result<String> {
    // The path is in the message because the caller decides what to do with the
    // failure by its `io::ErrorKind`, and a bare "Permission denied" names
    // nothing the user can go and fix.
    let meta = fs::metadata(path)
        .with_context(|| format!("could not stat {} to hash it", path.display()))?;
    let size = meta.len();
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    // This is a change-detection hash over the stat and the content, not a
    // content hash: size and mtime come first, and the whole content follows.
    // Hashing only a prefix missed an edit past it when the size and mtime
    // were kept (`cp -p`, rsync, a checkout), so a changed skill looked
    // unchanged.
    let stat_hasher = || {
        let mut hasher = Blake2b256::new();
        hasher.update(size.to_le_bytes());
        hasher.update(mtime.to_le_bytes());
        hasher
    };
    if size == 0 || size > MAX_SKILL_FILE_BYTES {
        if size > MAX_SKILL_FILE_BYTES {
            tracing::warn!(
                path = %path.display(),
                size,
                limit = MAX_SKILL_FILE_BYTES,
                "skill file over the size limit; change detection uses its stat only"
            );
        }
        return Ok(hex::encode(stat_hasher().finalize()));
    }
    // Best-effort: an unreadable file still gets a stat-only hash, so it is
    // listed rather than failing the scan. A read that fails part way also
    // falls back to the stat, never to a hash of the bytes read so far.
    let mut hasher = stat_hasher();
    match hash_content(path, &mut hasher) {
        Ok(()) => Ok(hex::encode(hasher.finalize())),
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "could not read file to hash it; change detection uses its stat only"
            );
            Ok(hex::encode(stat_hasher().finalize()))
        }
    }
}

/// Feeds the whole content of `path` to `hasher`.
fn hash_content(path: &Path, hasher: &mut Blake2b256) -> std::io::Result<()> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut buf = [0u8; 8192];
    loop {
        match file.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => hasher.update(&buf[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// Reads at most `limit` bytes from the start of `path`, decoding them
/// lossily (a cut may split a multibyte character).
fn read_prefix(path: &Path, limit: u64) -> std::io::Result<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?.take(limit).read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Extracts identity fields (name and description) from a skill file's YAML frontmatter.
///
/// Parses frontmatter between `---` delimiters to extract the `name` and `description` fields.
/// Returns `(None, None)` if no frontmatter is present.
fn extract_frontmatter_identity(content: &str) -> (Option<String>, Option<String>) {
    // Splitting delegates to skrills-validate so discovery and validation agree
    // on where the frontmatter block ends. Only the identity projection below
    // is specific to discovery.
    let Some(yaml) = skrills_validate::frontmatter::split_frontmatter(content).0 else {
        return (None, None);
    };

    // Parse YAML to extract name and description fields
    // Use a minimal struct to avoid pulling in complex types
    #[derive(serde::Deserialize)]
    struct MinimalFrontmatter {
        name: Option<String>,
        description: Option<String>,
    }

    match serde_norway::from_str::<MinimalFrontmatter>(&yaml) {
        Ok(fm) => {
            let name = fm.name.filter(|n| !n.trim().is_empty());
            let description = fm.description.filter(|d| !d.trim().is_empty());
            (name, description)
        }
        Err(e) => {
            tracing::debug!(error = %e, "Failed to parse skill frontmatter");
            (None, None)
        }
    }
}

/// Computes Jaccard similarity between two strings based on whitespace-separated word sets.
///
/// Returns a value in [0.0, 1.0] where 1.0 means identical word sets.
fn jaccard_similarity(a: &str, b: &str) -> f64 {
    use std::collections::HashSet;
    let words_a: Vec<String> = a.split_whitespace().map(|w| w.to_lowercase()).collect();
    let words_b: Vec<String> = b.split_whitespace().map(|w| w.to_lowercase()).collect();
    let set_a: HashSet<&str> = words_a.iter().map(|s| s.as_str()).collect();
    let set_b: HashSet<&str> = words_b.iter().map(|s| s.as_str()).collect();
    if set_a.is_empty() && set_b.is_empty() {
        return 0.0;
    }
    let intersection = set_a.intersection(&set_b).count();
    let union = set_a.union(&set_b).count();
    intersection as f64 / union as f64
}

/// Reports a symlink the walk refuses to follow. Skipping is deliberate (see
/// issue #135), but a user who links skills in from a dotfiles repo otherwise
/// sees them vanish with no explanation.
fn log_skipped_symlink(path: &Path) {
    tracing::info!(
        path = %path.display(),
        "symlink skipped: discovery does not follow symlinks (issue #135)"
    );
}

/// Signature of the per-file hash step. Production passes [`file_hash`]; tests
/// pass a stand-in to provoke failures a real walk only hits by racing.
type HashFn = fn(&Path) -> Result<String>;

/// Hashes `path`, or returns `None` when the file vanished between the walk
/// and the stat.
///
/// Only a vanished file is skipped: that is routine while
/// ~/.claude/plugins/cache is rewritten, and failing the whole scan for it made
/// discovery return nothing. Every other stat failure (EACCES, EIO, ELOOP)
/// would instead drop an entry from discovery, AGENTS.md and the MCP resource
/// list behind one warning that stdio `serve` sends to the host's log, so it
/// fails the scan where a caller can report it.
fn hash_unless_vanished(path: &Path, hash: HashFn) -> Result<Option<String>> {
    match hash(path) {
        Ok(digest) => Ok(Some(digest)),
        Err(e) => {
            let vanished = e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound);
            if !vanished {
                return Err(e);
            }
            tracing::debug!(
                path = %path.display(),
                "file vanished before it could be hashed (entry skipped)"
            );
            Ok(None)
        }
    }
}

/// Collects skill metadata from the provided roots.
fn collect_skills_from(
    roots: &[SkillRoot],
    dup_log: Option<&mut Vec<DuplicateInfo>>,
    max_depth: usize,
) -> Result<Vec<SkillMeta>> {
    collect_skills_with_hasher(roots, dup_log, max_depth, file_hash)
}

/// Which skills that stand for the same one are dropped.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dedup {
    /// Same relative path, or same frontmatter name and similar description.
    ByIdentity,
    /// Only a file already listed.
    ByPath,
}

fn collect_skills_with_hasher(
    roots: &[SkillRoot],
    dup_log: Option<&mut Vec<DuplicateInfo>>,
    max_depth: usize,
    hash_fn: HashFn,
) -> Result<Vec<SkillMeta>> {
    collect_deduped(roots, dup_log, max_depth, hash_fn, Dedup::ByIdentity)
}

fn collect_deduped(
    roots: &[SkillRoot],
    mut dup_log: Option<&mut Vec<DuplicateInfo>>,
    max_depth: usize,
    hash_fn: HashFn,
    dedup: Dedup,
) -> Result<Vec<SkillMeta>> {
    let mut skills = Vec::new();
    let mut listed = std::collections::HashSet::new();
    let mut seen: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new(); // name -> (source, root)
                                          // Frontmatter-name-based dedup: catches duplicates across roots with different paths
                                          // but the same frontmatter identity (name and similar description).
    let mut seen_by_fm_name: std::collections::HashMap<String, (String, String, Option<String>)> =
        std::collections::HashMap::new();
    // key: lowercased frontmatter name
    // value: (source_label, root_display, description)
    for root_cfg in roots {
        let root = &root_cfg.root;
        if !root.exists() {
            continue;
        }
        let rules_root = is_cursor_rules_root(root_cfg);
        // Sorted, so dedup winners and output order are the same on every
        // filesystem.
        let entries: Vec<_> = WalkDir::new(root)
            .min_depth(1)
            .max_depth(max_depth)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                // NOTE (TOCTOU, #135): a file could become a symlink between this
                // check and the later read. Mitigated by WalkDir's
                // follow_links(false) default and by skill directories being
                // user-controlled. Output paths are sanitized by the callers that
                // write them, not here.
                // See: https://github.com/athola/skrills/issues/135
                if e.file_type().is_symlink() {
                    log_skipped_symlink(e.path());
                    return false;
                }
                let name = e.file_name().to_string_lossy();
                if name.starts_with('.') {
                    return false;
                }
                if e.file_type().is_dir() {
                    return descend_into_dir(e, &name);
                }
                true
            })
            // Walkdir errors are surfaced via
            // `tracing::warn!` so a single unreadable subdirectory
            // doesn't silently shrink the discovered skill count.
            .filter_map(|e| match e {
                Ok(entry) => Some(entry),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        root = %root.display(),
                        "skill walk error (entry skipped)"
                    );
                    None
                }
            })
            .filter(|e| {
                if rules_root {
                    is_cursor_rule_file(e)
                } else {
                    is_skill_file(e)
                }
            })
            .collect();

        let metas: Vec<_> = entries
            .par_iter()
            .map(|entry| {
                let path = entry.path().to_path_buf();
                // A rule is named by its root-relative path without the
                // extension, so `a/x.mdc` and `b/x.mdc` stay distinct.
                let relative = diff_paths(&path, root).unwrap_or_else(|| path.clone());
                let name = if rules_root {
                    slash_name(&relative.with_extension(""))
                } else {
                    slash_name(&relative)
                };
                let Some(hash) = hash_unless_vanished(&path, hash_fn)? else {
                    return Ok(None);
                };
                // Extract frontmatter identity (best-effort, log errors)
                let (frontmatter_name, description) =
                    match read_prefix(&path, FRONTMATTER_PREFIX_BYTES) {
                        Ok(content) => extract_frontmatter_identity(&content),
                        Err(e) => {
                            // The skill is still listed, but without its name and
                            // description, so say so at a level an operator sees.
                            tracing::warn!(
                                path = %path.display(),
                                error = %e,
                                "could not read skill file; listed without its frontmatter"
                            );
                            (None, None)
                        }
                    };
                Ok(Some((name, path, hash, frontmatter_name, description)))
            })
            .collect::<Result<Vec<_>>>()?;

        for (name, path, hash, frontmatter_name, description) in metas.into_iter().flatten() {
            if dedup == Dedup::ByPath {
                if listed.insert(path.clone()) {
                    skills.push(SkillMeta {
                        name,
                        path,
                        source: root_cfg.source.clone(),
                        root: root.clone(),
                        hash,
                        description,
                        frontmatter_name,
                    });
                }
                continue;
            }
            if let Some((seen_src, seen_root)) = seen.get(&name) {
                if let Some(dup_log) = dup_log.as_mut() {
                    dup_log.push(DuplicateInfo {
                        name: name.clone(),
                        skipped_source: root_cfg.source.label(),
                        skipped_root: root.display().to_string(),
                        kept_source: seen_src.clone(),
                        kept_root: seen_root.clone(),
                    });
                }
                continue;
            }

            // Frontmatter-name dedup: same frontmatter name and similar description means duplicate
            if let Some(ref fm_name) = frontmatter_name {
                let fm_key = fm_name.to_lowercase();
                if let Some((prev_src, prev_root, prev_desc)) = seen_by_fm_name.get(&fm_key) {
                    let is_dup = match (&description, prev_desc) {
                        (Some(a), Some(b)) => jaccard_similarity(a, b) >= 0.5,
                        _ => false, // missing description = can't compare semantically
                    };
                    if is_dup {
                        if let Some(dup_log) = dup_log.as_mut() {
                            dup_log.push(DuplicateInfo {
                                name: name.clone(),
                                skipped_source: root_cfg.source.label(),
                                skipped_root: root.display().to_string(),
                                kept_source: prev_src.clone(),
                                kept_root: prev_root.clone(),
                            });
                        }
                        continue;
                    }
                }
                seen_by_fm_name.insert(
                    fm_key,
                    (
                        root_cfg.source.label(),
                        root.display().to_string(),
                        description.clone(),
                    ),
                );
            }

            skills.push(SkillMeta {
                name: name.clone(),
                path: path.clone(),
                source: root_cfg.source.clone(),
                root: root.clone(),
                hash,
                description,
                frontmatter_name,
            });
            seen.insert(name, (root_cfg.source.label(), root.display().to_string()));
        }
    }

    // Log discovery summary for observability
    let with_description = skills.iter().filter(|s| s.description.is_some()).count();
    tracing::info!(
        total_skills = skills.len(),
        with_description,
        without_description = skills.len().saturating_sub(with_description),
        "Skill discovery complete"
    );

    Ok(skills)
}

/// Discovers skill metadata from the provided roots.
///
/// Logs duplicate skill information if `dup_log` is provided. Duplicates happen
/// when a skill with the same name exists in multiple roots; the copy from the
/// root that comes first in `roots` is kept. Discovery does not reorder the
/// roots, so callers pass them in priority order (see [`default_priority`] and
/// [`load_priority_override`]).
///
/// Uses [`DEFAULT_MAX_DEPTH`] for directory traversal depth.
pub fn discover_skills(
    roots: &[SkillRoot],
    dup_log: Option<&mut Vec<DuplicateInfo>>,
) -> Result<Vec<SkillMeta>> {
    collect_skills_from(roots, dup_log, DEFAULT_MAX_DEPTH)
}

/// Discovers skill metadata from the provided roots with a custom depth limit.
///
/// Logs duplicate skill information if `dup_log` is provided. Duplicates happen
/// when a skill with the same name exists in multiple roots; the copy from the
/// root that comes first in `roots` is kept. Discovery does not reorder the
/// roots, so callers pass them in priority order (see [`default_priority`] and
/// [`load_priority_override`]).
///
/// The `max_depth` parameter controls how deep the scanner will traverse into subdirectories.
pub fn discover_skills_with_depth(
    roots: &[SkillRoot],
    dup_log: Option<&mut Vec<DuplicateInfo>>,
    max_depth: usize,
) -> Result<Vec<SkillMeta>> {
    collect_skills_from(roots, dup_log, max_depth)
}

/// Every skill file under `roots`, each path once.
///
/// [`discover_skills`] keeps one of the skills that stand for the same one,
/// which hides a plugin's newer version behind its older one. Cleanup compares
/// them, so it needs them all.
pub fn discover_every_copy(roots: &[SkillRoot]) -> Result<Vec<SkillMeta>> {
    collect_deduped(roots, None, DEFAULT_MAX_DEPTH, file_hash, Dedup::ByPath)
}

/// Collects agent metadata from the provided roots.
///
/// Uses [`DEFAULT_MAX_DEPTH`] for directory traversal depth, as
/// [`discover_skills`] does.
pub fn discover_agents(roots: &[SkillRoot]) -> Result<Vec<crate::types::AgentMeta>> {
    collect_agents_with_hasher(roots, file_hash)
}

fn collect_agents_with_hasher(
    roots: &[SkillRoot],
    hash_fn: HashFn,
) -> Result<Vec<crate::types::AgentMeta>> {
    let mut agents = Vec::new();
    for root_cfg in roots {
        let root = &root_cfg.root;
        if !root.exists() {
            continue;
        }
        for entry in WalkDir::new(root)
            .min_depth(1)
            .max_depth(DEFAULT_MAX_DEPTH)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                // NOTE (TOCTOU, #135): a file could become a symlink between this
                // check and the later read. Mitigated by WalkDir's
                // follow_links(false) default and by skill directories being
                // user-controlled. Output paths are sanitized by the callers that
                // write them, not here.
                // See: https://github.com/athola/skrills/issues/135
                if e.file_type().is_symlink() {
                    log_skipped_symlink(e.path());
                    return false;
                }
                let name = e.file_name().to_string_lossy();
                if name.starts_with('.') {
                    return false;
                }
                if e.file_type().is_dir() {
                    return descend_into_dir(e, &name);
                }
                true
            })
            // See paired note in `discover_skills`.
            .filter_map(|e| match e {
                Ok(entry) => Some(entry),
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        root = %root.display(),
                        "agent walk error (entry skipped)"
                    );
                    None
                }
            })
        {
            if !is_agent_file(&entry, root) {
                continue;
            }
            let path = entry.into_path();
            let name = slash_name(&diff_paths(&path, root).unwrap_or_else(|| path.clone()));
            let Some(hash) = hash_unless_vanished(&path, hash_fn)? else {
                continue;
            };
            agents.push(crate::types::AgentMeta {
                name,
                path: path.clone(),
                source: root_cfg.source.clone(),
                root: root.clone(),
                hash,
            });
        }
    }
    Ok(agents)
}

/// Extracts skill references from an AGENTS.md document.
///
/// Tokenizes input markdown to collect alphanumeric strings that are at least three
/// characters long and not common keywords.
pub fn extract_refs_from_agents(md: &str) -> std::collections::HashSet<String> {
    let mut refs = std::collections::HashSet::new();
    for line in md.lines() {
        for token in line.split(|c: char| !c.is_alphanumeric() && c != '-' && c != '_') {
            let t = token.trim();
            if t.chars().count() < 3 {
                continue;
            }
            if t.eq_ignore_ascii_case("skills") || t.eq_ignore_ascii_case("rules") {
                continue;
            }
            refs.insert(t.to_ascii_lowercase());
        }
    }
    refs
}

/// Which optional skill sources a scan includes, and in what order.
///
/// Every surface that answers "which skills exist" (MCP, REST, dashboard,
/// CLI) builds its roots with [`skill_roots`] from one of these, so they
/// agree.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootSettings {
    /// Scan `~/.claude/skills` and the Claude plugin cache
    /// (`SKRILLS_INCLUDE_CLAUDE`).
    pub include_claude: bool,
    /// Also scan Claude plugin marketplaces (`SKRILLS_INCLUDE_MARKETPLACE`);
    /// only together with `include_claude`.
    pub include_marketplace: bool,
    /// Source order from the manifest's `priority` list; sources it leaves
    /// out follow in [`default_priority`] order.
    pub priority: Option<Vec<String>>,
}

impl RootSettings {
    /// Every source, in the default order.
    pub fn all() -> Self {
        Self {
            include_claude: true,
            include_marketplace: true,
            priority: None,
        }
    }

    /// The settings the user configured: `SKRILLS_INCLUDE_CLAUDE`,
    /// `SKRILLS_INCLUDE_MARKETPLACE` and the manifest's priority list.
    pub fn from_env() -> Result<Self> {
        Ok(Self {
            include_claude: skrills_state::env_include_claude(),
            include_marketplace: skrills_state::env_include_marketplace(),
            priority: skrills_state::load_manifest_settings()?.priority,
        })
    }
}

/// The skill roots under `home` that `settings` selects, in priority order,
/// followed by `extra` directories.
pub fn skill_roots(home: &Path, settings: &RootSettings, extra: &[PathBuf]) -> Vec<SkillRoot> {
    let mut order = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let requested = settings
        .priority
        .iter()
        .flatten()
        .filter_map(|key| parse_source_key(key));
    for source in requested.chain(default_priority()) {
        if seen.insert(source.label()) {
            order.push(source);
        }
    }
    let mut roots = Vec::new();
    for source in order {
        let root = match source {
            SkillSource::Codex => home.join(".codex/skills"),
            SkillSource::Mirror => home.join(".codex/skills-mirror"),
            SkillSource::Claude if settings.include_claude => home.join(".claude/skills"),
            // The one Copilot reads and sync writes, then the places earlier
            // syncs used.
            SkillSource::Copilot => {
                let mut dirs = vec![crate::copilot_config_root(home)];
                dirs.extend(dirs::config_dir().map(|dir| dir.join("copilot")));
                dirs.push(home.join(".copilot"));
                let mut listed = std::collections::HashSet::new();
                dirs.retain(|dir| listed.insert(dir.clone()));
                roots.extend(dirs.into_iter().map(|dir| SkillRoot {
                    root: dir.join("skills"),
                    source: SkillSource::Copilot,
                }));
                continue;
            }
            // Where Cursor loads skills and sync writes them.
            SkillSource::Cursor => home.join(".cursor/skills"),
            SkillSource::Marketplace if settings.include_claude && settings.include_marketplace => {
                home.join(".claude/plugins/marketplaces")
            }
            SkillSource::Cache if settings.include_claude => home.join(".claude/plugins/cache"),
            SkillSource::Agent => home.join(".agents/skills"),
            // Claude sources left out by the settings, and extra directories,
            // which come from `extra` only. `SkillSource` is
            // `#[non_exhaustive]`; a new variant gets no root until mapped.
            _ => continue,
        };
        roots.push(SkillRoot { root, source });
    }
    roots.extend(extra_skill_roots(extra));
    roots
}

/// Builds skill roots from extra directories.
pub fn extra_skill_roots(extra: &[PathBuf]) -> Vec<SkillRoot> {
    extra
        .iter()
        .enumerate()
        .map(|(i, p)| SkillRoot {
            root: p.clone(),
            source: SkillSource::Extra(u32::try_from(i).unwrap_or(u32::MAX)),
        })
        .collect()
}

/// Returns skill roots from custom directories, or the roots `settings`
/// selects under the home directory if there are none.
///
/// Custom directories are assigned `SkillSource` based on path component
/// matching, most specific first:
/// - `skills-mirror` component → `SkillSource::Mirror`
/// - `plugins/cache` → `SkillSource::Cache`
/// - `plugins/marketplaces` → `SkillSource::Marketplace`
/// - `.agents` component → `SkillSource::Agent`
/// - `.claude` component → `SkillSource::Claude`
/// - `.codex` component → `SkillSource::Codex`
/// - `.copilot` or `copilot` component, or under `COPILOT_HOME` →
///   `SkillSource::Copilot`
/// - `.cursor` component → `SkillSource::Cursor`
/// - Otherwise → `SkillSource::Extra(index)`
pub fn skill_roots_or_default(custom: &[PathBuf], settings: &RootSettings) -> Vec<SkillRoot> {
    if custom.is_empty() {
        dirs::home_dir()
            .map(|home| skill_roots(&home, settings, &[]))
            .unwrap_or_default()
    } else {
        let copilot = dirs::home_dir().map(|home| crate::copilot_config_root(&home));
        custom
            .iter()
            .enumerate()
            .map(|(i, p)| {
                // Match against individual path components to avoid false positives
                // from substring matching (e.g. "/home/alice/my-codex-tools")
                let has_component = |name: &str| {
                    p.components().any(|c| {
                        c.as_os_str()
                            .to_str()
                            .is_some_and(|s| s.eq_ignore_ascii_case(name))
                    })
                };
                let has_pair = |first: &str, second: &str| {
                    let names: Vec<_> = p
                        .components()
                        .filter_map(|c| c.as_os_str().to_str())
                        .collect();
                    names.windows(2).any(|w| {
                        w[0].eq_ignore_ascii_case(first) && w[1].eq_ignore_ascii_case(second)
                    })
                };
                let source = if has_component("skills-mirror") {
                    SkillSource::Mirror
                } else if has_pair("plugins", "cache") {
                    SkillSource::Cache
                } else if has_pair("plugins", "marketplaces") {
                    SkillSource::Marketplace
                } else if has_component(".agents") {
                    SkillSource::Agent
                } else if has_component(".claude") {
                    SkillSource::Claude
                } else if has_component(".codex") {
                    SkillSource::Codex
                } else if has_component(".copilot")
                    || has_component("copilot")
                    || copilot.as_ref().is_some_and(|dir| p.starts_with(dir))
                {
                    SkillSource::Copilot
                } else if has_component(".cursor") {
                    SkillSource::Cursor
                } else {
                    SkillSource::Extra(u32::try_from(i).unwrap_or(u32::MAX))
                };
                SkillRoot {
                    root: p.clone(),
                    source,
                }
            })
            .collect()
    }
}

/// Computes the BLAKE2b-256 hash of a file.
pub fn hash_file(path: &Path) -> Result<String> {
    file_hash(path)
}

/// Determines effective skill source priority.
///
/// Uses `override_order` if provided; otherwise, defaults to `default_priority`.
///
/// ```
/// use skrills_discovery::{priority_with_override, SkillSource};
///
/// let override_order = vec![SkillSource::Mirror, SkillSource::Codex];
/// let prioritized = priority_with_override(Some(override_order.clone()));
/// assert_eq!(prioritized, override_order);
///
/// let fallback = priority_with_override(None);
/// assert!(fallback.starts_with(&[SkillSource::Codex, SkillSource::Mirror]));
/// ```
pub fn priority_with_override(override_order: Option<Vec<SkillSource>>) -> Vec<SkillSource> {
    override_order.unwrap_or_else(default_priority)
}

/// Discover hookify rules from known locations.
///
/// Scans for rule configuration files in:
/// - `~/.claude/hooks/` (user-level rules)
/// - `<project>/.claude/hooks/` (project-level rules)
/// - `<project>/.hookify/` (hookify-specific rules)
///
/// When the project is the home directory, its rules are listed once, as
/// user-level ones.
pub fn discover_rules(home: &Path, project_dir: Option<&Path>) -> Vec<RuleMeta> {
    let mut rules = Vec::new();

    // Check ~/.claude/hooks/ for user-level rules
    let user_hooks = home.join(".claude").join("hooks");
    if user_hooks.is_dir() {
        scan_hooks_dir(&user_hooks, "user", &mut rules);
    }

    // Check project-level hooks
    if let Some(proj) = project_dir {
        let proj_hooks = proj.join(".claude").join("hooks");
        if proj_hooks.is_dir() && !same_dir(&proj_hooks, &user_hooks) {
            scan_hooks_dir(&proj_hooks, "project", &mut rules);
        }
        let hookify_dir = proj.join(".hookify");
        if hookify_dir.is_dir() {
            scan_hooks_dir(&hookify_dir, "hookify", &mut rules);
        }
    }

    rules
}

/// Whether both paths lead to one existing directory, also through symlinks.
fn same_dir(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

/// Scan a directory for hook/rule configuration files.
fn scan_hooks_dir(dir: &Path, source: &str, rules: &mut Vec<RuleMeta>) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) => {
            tracing::warn!(dir = %dir.display(), error = %e, "could not list rule directory");
            return;
        }
    };
    // Sorted, so rules come out in the same order on every filesystem.
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if !path
            .extension()
            .is_some_and(|e| e == "json" || e == "yaml" || e == "yml" || e == "toml")
        {
            continue;
        }
        match read_rule_file(&path) {
            Ok(contents) => {
                if let Some(rule) = parse_rule_file(&path, &contents, source) {
                    rules.push(rule);
                }
            }
            Err(e) => tracing::warn!(
                path = %path.display(),
                error = %e,
                "rule file skipped: could not read it"
            ),
        }
    }
}

/// Reads a rule file, refusing one over `MAX_RULE_FILE_BYTES`.
fn read_rule_file(path: &Path) -> Result<String> {
    let size = fs::metadata(path)?.len();
    if size > MAX_RULE_FILE_BYTES {
        anyhow::bail!("{size} bytes exceeds the {MAX_RULE_FILE_BYTES}-byte limit");
    }
    Ok(fs::read_to_string(path)?)
}

/// Attempt to parse a rule configuration file into `RuleMeta`.
fn parse_rule_file(path: &Path, contents: &str, source: &str) -> Option<RuleMeta> {
    let name = path.file_stem()?.to_str()?.to_string();
    let category = infer_category_from_name(&name);

    // JSON is a subset of YAML, so one parser reads both. TOML has no parser
    // in this crate; its top-level `key = "value"` lines are read directly.
    let is_toml = path.extension().is_some_and(|e| e == "toml");
    let fields = if is_toml {
        toml_top_level_strings(contents)
    } else {
        yaml_top_level_fields(contents)
    };
    let string = |key: &str| {
        fields
            .iter()
            .find(|(k, _)| k == key)
            .and_then(|(_, v)| v.as_str().map(str::to_string))
            .filter(|v| !v.trim().is_empty())
    };
    let enabled = fields
        .iter()
        .find(|(k, _)| k == "enabled")
        .and_then(|(_, v)| v.as_bool())
        .unwrap_or(true);

    Some(RuleMeta {
        name,
        path: path.to_path_buf(),
        source: source.to_string(),
        category,
        enabled,
        description: string("description"),
        command: string("command"),
    })
}

/// Top-level keys of a YAML (or JSON) mapping; empty when it is not one.
fn yaml_top_level_fields(contents: &str) -> Vec<(String, serde_json::Value)> {
    match serde_norway::from_str::<serde_json::Map<String, serde_json::Value>>(contents) {
        Ok(map) => map.into_iter().collect(),
        Err(e) => {
            tracing::debug!(error = %e, "rule file is not a mapping");
            Vec::new()
        }
    }
}

/// Top-level `key = "string"` and `key = true|false` lines of a TOML file,
/// up to its first table header.
fn toml_top_level_strings(contents: &str) -> Vec<(String, serde_json::Value)> {
    contents
        .lines()
        .map(str::trim)
        .take_while(|line| !line.starts_with('['))
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            let value = value.trim();
            let parsed = match value {
                "true" => serde_json::Value::Bool(true),
                "false" => serde_json::Value::Bool(false),
                _ => serde_json::Value::String(
                    value.strip_prefix('"')?.strip_suffix('"')?.to_string(),
                ),
            };
            Some((key.trim().to_string(), parsed))
        })
        .collect()
}

/// Infer a `RuleCategory` from a rule file name.
fn infer_category_from_name(name: &str) -> RuleCategory {
    let lower = name.to_lowercase();
    if lower.contains("pre-commit") || lower.contains("precommit") {
        RuleCategory::PreCommit
    } else if lower.contains("post-commit") || lower.contains("postcommit") {
        RuleCategory::PostCommit
    } else if lower.contains("pre-push") || lower.contains("prepush") {
        RuleCategory::PrePush
    } else if lower.contains("prompt") || lower.contains("submit") {
        RuleCategory::PromptSubmit
    } else if lower.contains("notif") {
        RuleCategory::Notification
    } else {
        RuleCategory::Other(name.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    /// Holds the environment lock with the variables `skill_roots` reads for
    /// Copilot unset. Fields drop in order, so they are restored before the
    /// lock is released.
    struct NoCopilotEnv {
        _copilot: skrills_test_utils::EnvVarGuard,
        _xdg: skrills_test_utils::EnvVarGuard,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    fn no_copilot_env() -> NoCopilotEnv {
        let lock = skrills_test_utils::env_guard();
        NoCopilotEnv {
            _copilot: skrills_test_utils::set_env_var("COPILOT_HOME", None),
            _xdg: skrills_test_utils::set_env_var("XDG_CONFIG_HOME", None),
            _lock: lock,
        }
    }

    fn every_root(home: &Path) -> Vec<SkillRoot> {
        skill_roots(home, &RootSettings::all(), &[])
    }

    #[test]
    fn test_extract_refs() {
        let md = "foo SKILL.md bar rules baz";
        let refs = extract_refs_from_agents(md);
        assert!(refs.contains("foo"));
        assert!(!refs.contains("rules"));
    }

    #[test]
    fn roots_use_priority_order() {
        let _env = no_copilot_env();
        let tmp = tempdir().unwrap();
        let roots = every_root(tmp.path());
        let labels: Vec<_> = roots.iter().map(|r| r.source.label()).collect();
        // Note: "copilot" appears twice - once for XDG path (~/.config/copilot/skills)
        // and once for legacy path (~/.copilot/skills) for multi-faceted discovery
        assert_eq!(
            labels,
            vec![
                "codex",
                "mirror",
                "claude",
                "copilot", // XDG path
                "copilot", // Legacy path
                "cursor",
                "marketplace",
                "cache",
                "agent"
            ]
        );
    }

    /// `~/.agents/skills` is where sync writes skills for Codex (and where
    /// Cursor, Copilot CLI and others load them); `~/.agent/skills` is read by
    /// no tool.
    #[test]
    fn roots_scan_the_shared_agents_skills_dir() {
        let _env = no_copilot_env();
        let home = Path::new("/home/user");
        let roots: Vec<_> = every_root(home).into_iter().map(|r| r.root).collect();
        assert!(roots.contains(&home.join(".agents/skills")), "{roots:?}");
        assert!(!roots.contains(&home.join(".agent/skills")), "{roots:?}");
    }

    #[test]
    fn extra_skill_roots_preserve_input_order() {
        let one = PathBuf::from("/tmp/one");
        let two = PathBuf::from("/tmp/two");
        let roots = extra_skill_roots(&[one.clone(), two.clone()]);
        assert_eq!(roots.len(), 2);
        assert_eq!(roots[0].root, one);
        assert_eq!(roots[1].root, two);
        assert!(matches!(roots[0].source, SkillSource::Extra(0)));
        assert!(matches!(roots[1].source, SkillSource::Extra(1)));
    }

    #[cfg(unix)]
    #[test]
    fn discover_skills_lists_a_file_whose_contents_cannot_be_read() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempdir().unwrap();
        let root = tmp.path().join("codex");
        fs::create_dir_all(&root).unwrap();
        let skill = root.join("SKILL.md");
        // Valid frontmatter, so a missing description below can only mean the
        // read failed.
        fs::write(&skill, "---\nname: secret\ndescription: hidden\n---\nbody").unwrap();
        let mut perms = fs::metadata(&skill).unwrap().permissions();
        perms.set_mode(0o000);
        fs::set_permissions(&skill, perms).unwrap();
        if fs::read_to_string(&skill).is_ok() {
            // root ignores mode 000; nothing to test.
            return;
        }

        let roots = vec![SkillRoot {
            root: root.clone(),
            source: SkillSource::Codex,
        }];
        // The hash is computed from the stat alone, and the frontmatter read is
        // best-effort, so the skill is still discovered without its identity.
        let skills = discover_skills(&roots, None).unwrap();
        assert_eq!(skills.len(), 1);
        assert!(skills[0].description.is_none());
    }

    /// Deletes the file, then hashes it, reproducing the race where an entry
    /// vanishes between the walk and the stat. The NotFound reaches the real
    /// downcast in `hash_unless_vanished` through the real `file_hash`.
    fn vanish_then_hash(path: &Path) -> Result<String> {
        if path.to_string_lossy().contains("vanishing") {
            fs::remove_file(path).unwrap();
        }
        file_hash(path)
    }

    #[test]
    fn discover_skills_skips_a_skill_that_vanishes_before_it_is_hashed() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("codex");
        fs::create_dir_all(root.join("vanishing")).unwrap();
        fs::create_dir_all(root.join("kept")).unwrap();
        fs::write(root.join("vanishing/SKILL.md"), "gone").unwrap();
        fs::write(root.join("kept/SKILL.md"), "here").unwrap();
        let roots = vec![SkillRoot {
            root: root.clone(),
            source: SkillSource::Codex,
        }];

        let skills = collect_skills_with_hasher(&roots, None, DEFAULT_MAX_DEPTH, vanish_then_hash)
            .expect("a vanished skill must not fail the scan");

        let names: Vec<_> = skills.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["kept/SKILL.md"]);
    }

    #[test]
    fn discover_agents_skips_an_agent_that_vanishes_before_it_is_hashed() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("claude");
        fs::create_dir_all(root.join("agents")).unwrap();
        fs::write(root.join("agents/vanishing.md"), "gone").unwrap();
        fs::write(root.join("agents/kept.md"), "here").unwrap();
        let roots = vec![SkillRoot {
            root: root.clone(),
            source: SkillSource::Claude,
        }];

        let agents = collect_agents_with_hasher(&roots, vanish_then_hash)
            .expect("a vanished agent must not fail the scan");

        let names: Vec<_> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["agents/kept.md"]);
    }

    #[test]
    fn discover_agents_honours_the_default_max_depth() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("claude");
        // agents/ sits at depth 1, so DEFAULT_MAX_DEPTH - 1 nested dirs put the
        // file at DEFAULT_MAX_DEPTH + 1, one level past the limit.
        let mut deep = root.join("agents");
        for i in 0..DEFAULT_MAX_DEPTH - 1 {
            deep = deep.join(format!("d{i}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("too-deep.md"), "x").unwrap();
        fs::write(root.join("agents/shallow.md"), "x").unwrap();
        let roots = vec![SkillRoot {
            root: root.clone(),
            source: SkillSource::Claude,
        }];

        let agents = discover_agents(&roots).unwrap();
        let names: Vec<_> = agents.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, vec!["agents/shallow.md"]);
    }

    /// Records the `message` field of every event at `level` or above.
    #[cfg(unix)]
    struct MessageCapture {
        level: tracing::Level,
        messages: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    }

    #[cfg(unix)]
    impl tracing::Subscriber for MessageCapture {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            *metadata.level() <= self.level
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Message(String);
            impl tracing::field::Visit for Message {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if field.name() == "message" {
                        self.0 = format!("{value:?}");
                    }
                }
            }
            let mut message = Message(String::new());
            event.record(&mut message);
            self.messages.lock().unwrap().push(message.0);
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    #[cfg(unix)]
    #[test]
    fn discover_skills_reports_a_skipped_symlink_at_info() {
        let tmp = tempdir().unwrap();
        let elsewhere = tmp.path().join("dotfiles/linked");
        fs::create_dir_all(&elsewhere).unwrap();
        fs::write(elsewhere.join("SKILL.md"), "linked").unwrap();
        let root = tmp.path().join("claude");
        fs::create_dir_all(&root).unwrap();
        std::os::unix::fs::symlink(&elsewhere, root.join("linked")).unwrap();
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Claude,
        }];

        let messages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let capture = MessageCapture {
            level: tracing::Level::INFO,
            messages: messages.clone(),
        };
        // The walk filter runs on the calling thread, so a thread-local
        // subscriber sees the event.
        let skills =
            tracing::subscriber::with_default(capture, || discover_skills(&roots, None)).unwrap();

        assert!(skills.is_empty(), "symlinks are still not followed");
        let messages = messages.lock().unwrap();
        assert!(
            messages.iter().any(|m| m.contains("symlink skipped")),
            "expected a symlink diagnostic at info, got {messages:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn discover_skills_propagates_a_hash_error_that_is_not_a_vanished_file() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempdir().unwrap();
        let root = tmp.path().join("codex");
        fs::create_dir_all(&root).unwrap();
        let skill = root.join("SKILL.md");
        fs::write(&skill, "content").unwrap();

        // Readable but not searchable: the walk still lists the entry from the
        // directory record, while `fs::metadata` on the child fails with EACCES.
        let mut perms = fs::metadata(&root).unwrap().permissions();
        perms.set_mode(0o444);
        fs::set_permissions(&root, perms).unwrap();

        let roots = vec![SkillRoot {
            root: root.clone(),
            source: SkillSource::Codex,
        }];
        let stat_denied = fs::metadata(&skill).is_err();
        let outcome = if stat_denied {
            Some(discover_skills(&roots, None))
        } else {
            None
        };
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();

        // As root, or on a filesystem that ignores the mode, EACCES cannot be
        // provoked and there is nothing to assert.
        let Some(outcome) = outcome else {
            return;
        };
        let err = outcome.expect_err("a stat failure other than NotFound must fail the scan");
        assert!(
            err.to_string().contains("SKILL.md"),
            "the error should name the file it could not hash: {err}"
        );
    }

    #[test]
    fn test_priority_with_override_uses_override() {
        let override_order = Some(vec![SkillSource::Claude, SkillSource::Codex]);
        let result = priority_with_override(override_order);
        assert_eq!(result.len(), 2);
        assert_eq!(result[0], SkillSource::Claude);
        assert_eq!(result[1], SkillSource::Codex);
    }

    #[test]
    fn test_priority_with_override_uses_default_when_none() {
        let result = priority_with_override(None);
        assert_eq!(result, default_priority());
    }

    #[test]
    fn test_load_priority_override_empty_returns_none() {
        let settings = || Ok(None);
        let result = load_priority_override(&settings).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_load_priority_override_parses_valid_keys() {
        let settings = || Ok(Some(vec!["codex".to_string(), "claude".to_string()]));
        let result = load_priority_override(&settings).unwrap();
        assert!(result.is_some());
        let order = result.unwrap();
        assert_eq!(order.len(), 2);
        assert_eq!(order[0], SkillSource::Codex);
        assert_eq!(order[1], SkillSource::Claude);
    }

    #[test]
    fn test_load_priority_override_deduplicates() {
        let settings = || {
            Ok(Some(vec![
                "codex".to_string(),
                "codex".to_string(),
                "claude".to_string(),
            ]))
        };
        let result = load_priority_override(&settings).unwrap();
        assert!(result.is_some());
        let order = result.unwrap();
        assert_eq!(order.len(), 2);
        assert_eq!(order[0], SkillSource::Codex);
        assert_eq!(order[1], SkillSource::Claude);
    }

    #[test]
    fn test_load_priority_override_ignores_invalid_keys() {
        let settings = || {
            Ok(Some(vec![
                "codex".to_string(),
                "invalid-key".to_string(),
                "claude".to_string(),
            ]))
        };
        let result = load_priority_override(&settings).unwrap();
        assert!(result.is_some());
        let order = result.unwrap();
        assert_eq!(order.len(), 2);
        assert_eq!(order[0], SkillSource::Codex);
        assert_eq!(order[1], SkillSource::Claude);
    }

    #[test]
    fn test_load_priority_override_all_invalid_returns_none() {
        let settings = || Ok(Some(vec!["invalid1".to_string(), "invalid2".to_string()]));
        let result = load_priority_override(&settings).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_extract_refs_from_agents_filters_skills_keyword() {
        let md = "Use rust_testing skill for testing";
        let refs = extract_refs_from_agents(md);
        assert!(refs.contains("use"));
        assert!(refs.contains("rust_testing"));
        assert!(refs.contains("testing"));
        assert!(!refs.contains("skills"));
    }

    #[test]
    fn test_extract_refs_from_agents_filters_rules_keyword() {
        let md = "Follow the rules for coding";
        let refs = extract_refs_from_agents(md);
        assert!(refs.contains("follow"));
        assert!(refs.contains("coding"));
        assert!(!refs.contains("rules"));
    }

    #[test]
    fn test_extract_refs_from_agents_handles_multiline() {
        let md = "Line one\nLine two with python\nLine three";
        let refs = extract_refs_from_agents(md);
        assert!(refs.contains("line"));
        assert!(refs.contains("one"));
        assert!(refs.contains("two"));
        assert!(refs.contains("python"));
        assert!(refs.contains("three"));
    }

    #[test]
    fn test_extract_refs_from_agents_handles_special_chars() {
        let md = "test-case, foo_bar; baz:qux";
        let refs = extract_refs_from_agents(md);
        assert!(refs.contains("test-case"));
        assert!(refs.contains("foo_bar"));
        assert!(refs.contains("baz"));
        assert!(refs.contains("qux"));
    }

    #[test]
    fn test_discover_skills_with_duplicates() {
        let tmp = tempdir().unwrap();

        let codex_root = tmp.path().join("codex");
        fs::create_dir_all(codex_root.join("test-skill")).unwrap();
        fs::write(codex_root.join("test-skill/SKILL.md"), "codex version").unwrap();

        let claude_root = tmp.path().join("claude");
        fs::create_dir_all(claude_root.join("test-skill")).unwrap();
        fs::write(claude_root.join("test-skill/SKILL.md"), "claude version").unwrap();

        let roots = vec![
            SkillRoot {
                root: codex_root,
                source: SkillSource::Codex,
            },
            SkillRoot {
                root: claude_root,
                source: SkillSource::Claude,
            },
        ];

        let mut dup_log = vec![];
        let skills = discover_skills(&roots, Some(&mut dup_log)).unwrap();

        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].source, SkillSource::Codex);

        assert_eq!(dup_log.len(), 1);
        assert_eq!(dup_log[0].name, "test-skill/SKILL.md");
        assert_eq!(dup_log[0].kept_source, "codex");
        assert_eq!(dup_log[0].skipped_source, "claude");
    }

    #[test]
    fn test_discover_skills_max_depth_limit() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("skills");

        let deep_path = root.join("a/b/c/d/e/f/g");
        fs::create_dir_all(&deep_path).unwrap();
        fs::write(deep_path.join("SKILL.md"), "deep skill").unwrap();

        let shallow_path = root.join("shallow");
        fs::create_dir_all(&shallow_path).unwrap();
        fs::write(shallow_path.join("SKILL.md"), "shallow skill").unwrap();

        // Path deliberately deeper than MAX_SKILL_DEPTH to ensure it is ignored.
        let too_deep_path = root.join(
            [
                "d1", "d2", "d3", "d4", "d5", "d6", "d7", "d8", "d9", "d10", "d11", "d12", "d13",
                "d14", "d15", "d16", "d17", "d18", "d19", "d20", "d21",
            ]
            .iter()
            .collect::<PathBuf>(),
        );
        fs::create_dir_all(&too_deep_path).unwrap();
        fs::write(too_deep_path.join("SKILL.md"), "too deep").unwrap();

        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Codex,
        }];

        let skills = discover_skills(&roots, None).unwrap();

        assert_eq!(skills.len(), 2);
        let names: Vec<_> = skills.iter().map(|s| s.name.as_str()).collect();
        assert!(names.iter().any(|n| n.contains("shallow")));
        assert!(names.iter().any(|n| n.contains("a/b/c/d/e/f/g")));
        assert!(!names.iter().any(|n| n.contains("d21")));
    }

    #[test]
    fn test_discover_skills_ignores_directories() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("skills");
        fs::create_dir_all(&root).unwrap();

        fs::create_dir_all(root.join("SKILL.md")).unwrap();

        let skill_dir = root.join("real-skill");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(skill_dir.join("SKILL.md"), "real skill").unwrap();

        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Codex,
        }];

        let skills = discover_skills(&roots, None).unwrap();

        assert_eq!(skills.len(), 1);
        assert!(skills[0].name.contains("real-skill"));
    }

    #[test]
    fn test_hash_file_consistent() {
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("test.md");
        fs::write(&file, "test content").unwrap();

        let hash1 = hash_file(&file).unwrap();
        let hash2 = hash_file(&file).unwrap();

        assert_eq!(hash1, hash2);
        assert!(!hash1.is_empty());
    }

    #[test]
    fn hash_file_is_64_lowercase_hex_digits() {
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("len.md");
        fs::write(&file, "len").unwrap();

        let hash = hash_file(&file).unwrap();
        assert_eq!(hash.len(), 64, "BLAKE2b-256 hex is 64 chars");
        // `SkillMeta.hash` decides cache staleness, so uppercase digits or a
        // shortened byte would make every skill look changed.
        assert!(
            hash.chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "hash should be lowercase hex: {hash}"
        );
    }

    #[test]
    fn hash_file_differs_for_different_content() {
        let tmp = tempdir().unwrap();

        let file1 = tmp.path().join("test1.md");
        fs::write(&file1, "content 1").unwrap();

        let file2 = tmp.path().join("test2.md");
        fs::write(&file2, "content 2").unwrap();

        let hash1 = hash_file(&file1).unwrap();
        let hash2 = hash_file(&file2).unwrap();

        assert!(!hash1.is_empty());
        assert_ne!(hash1, hash2, "different content should hash differently");
    }

    #[test]
    fn hash_file_detects_same_size_content_change() {
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("same_size.md");
        fs::write(&file, "abcd1234").unwrap();
        let hash1 = hash_file(&file).unwrap();

        // Overwrite with same length content but different bytes.
        fs::write(&file, "wxyz5678").unwrap();
        // Ensure mtime advances for filesystems with coarse resolution.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let hash2 = hash_file(&file).unwrap();

        assert_ne!(hash1, hash2, "hash should change when content changes");
    }

    #[test]
    fn hash_file_detects_a_change_past_the_first_kilobyte_with_mtime_preserved() {
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("long.md");
        let mut content = vec![b'a'; 4096];
        fs::write(&file, &content).unwrap();
        let mtime = fs::metadata(&file).unwrap().modified().unwrap();
        let hash1 = hash_file(&file).unwrap();

        // Same length, one byte changed well past 1024, mtime put back the way
        // `cp -p`, rsync or a git checkout can leave it.
        content[3000] = b'b';
        fs::write(&file, &content).unwrap();
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), mtime);
        let hash2 = hash_file(&file).unwrap();

        assert_ne!(
            hash1, hash2,
            "a change after byte 1024 must change the hash"
        );
    }

    #[test]
    fn test_priority_labels() {
        let labels = priority_labels();
        assert_eq!(
            labels,
            vec![
                "codex",
                "mirror",
                "claude",
                "copilot",
                "cursor",
                "marketplace",
                "cache",
                "agent"
            ]
        );
    }

    #[test]
    fn test_priority_labels_and_rank_map() {
        let (labels, rank_map) = priority_labels_and_rank_map();

        assert_eq!(labels.len(), 8);
        assert_eq!(rank_map.len(), 8);

        assert_eq!(rank_map.get("codex").unwrap(), 1);
        assert_eq!(rank_map.get("mirror").unwrap(), 2);
        assert_eq!(rank_map.get("claude").unwrap(), 3);
        assert_eq!(rank_map.get("copilot").unwrap(), 4);
        assert_eq!(rank_map.get("cursor").unwrap(), 5);
        assert_eq!(rank_map.get("marketplace").unwrap(), 6);
        assert_eq!(rank_map.get("cache").unwrap(), 7);
        assert_eq!(rank_map.get("agent").unwrap(), 8);
    }

    #[test]
    fn test_discover_skills_empty_root() {
        let tmp = tempdir().unwrap();
        let empty_root = tmp.path().join("empty");
        fs::create_dir_all(&empty_root).unwrap();

        let roots = vec![SkillRoot {
            root: empty_root,
            source: SkillSource::Codex,
        }];

        let skills = discover_skills(&roots, None).unwrap();
        assert_eq!(skills.len(), 0);
    }

    #[test]
    fn test_discover_skills_nonexistent_root() {
        let tmp = tempdir().unwrap();
        let nonexistent = tmp.path().join("does-not-exist");

        let roots = vec![SkillRoot {
            root: nonexistent,
            source: SkillSource::Codex,
        }];

        let skills = discover_skills(&roots, None).unwrap();
        assert_eq!(skills.len(), 0);
    }

    #[test]
    fn test_discover_skills_respects_custom_depth() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("skills");

        // Create skill at depth 3 (a/b/c)
        let deep_path = root.join("a/b/c");
        fs::create_dir_all(&deep_path).unwrap();
        fs::write(deep_path.join("SKILL.md"), "deep skill").unwrap();

        let roots = vec![SkillRoot {
            root: root.clone(),
            source: SkillSource::Codex,
        }];

        // With depth 2, should NOT find the skill at depth 3
        let skills = discover_skills_with_depth(&roots, None, 2).unwrap();
        assert!(
            skills.is_empty(),
            "Skill at depth 3 should not be found with max_depth=2"
        );

        // With depth 4, should find it
        let skills = discover_skills_with_depth(&roots, None, 4).unwrap();
        assert_eq!(
            skills.len(),
            1,
            "Skill at depth 3 should be found with max_depth=4"
        );
    }

    // ============================================================
    // Frontmatter identity extraction tests
    // ============================================================

    #[test]
    fn extract_frontmatter_identity_from_valid_frontmatter() {
        let content = r#"---
name: test-skill
description: This is a test skill description
version: 1.0.0
---

# Test Skill Content
"#;
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert_eq!(desc, Some("This is a test skill description".to_string()));
    }

    #[test]
    fn extract_frontmatter_identity_returns_none_for_missing_description() {
        let content = r#"---
name: test-skill
version: 1.0.0
---

# Test Skill Content
"#;
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert!(desc.is_none());
    }

    #[test]
    fn extract_frontmatter_identity_returns_none_for_empty_description() {
        let content = r#"---
name: test-skill
description: ""
---

# Test Skill Content
"#;
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert!(desc.is_none());
    }

    #[test]
    fn extract_frontmatter_identity_returns_none_for_no_frontmatter() {
        let content = "# Just Markdown\n\nNo frontmatter here.";
        let (name, desc) = extract_frontmatter_identity(content);
        assert!(name.is_none());
        assert!(desc.is_none());
    }

    #[test]
    fn extract_frontmatter_identity_returns_none_for_unclosed_frontmatter() {
        let content = r#"---
name: test-skill
description: This will not be extracted
"#;
        let (name, desc) = extract_frontmatter_identity(content);
        assert!(name.is_none());
        assert!(desc.is_none());
    }

    #[test]
    fn extract_frontmatter_identity_handles_leading_whitespace() {
        let content = r#"
---
name: test-skill
description: Description with leading whitespace
---

Content
"#;
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert_eq!(
            desc,
            Some("Description with leading whitespace".to_string())
        );
    }

    #[test]
    fn extract_frontmatter_identity_yaml_special_characters() {
        // Test quotes in description
        let content = r#"---
name: test-skill
description: "Description with 'quotes' and \"double quotes\""
---
Content
"#;
        let (_, desc) = extract_frontmatter_identity(content);
        assert_eq!(
            desc,
            Some("Description with 'quotes' and \"double quotes\"".to_string())
        );

        // Test colon in description (must be quoted in YAML)
        let content = r#"---
name: test-skill
description: "Note: this has a colon"
---
Content
"#;
        let (_, desc) = extract_frontmatter_identity(content);
        assert_eq!(desc, Some("Note: this has a colon".to_string()));

        // Test newlines in multiline description
        let content = r#"---
name: test-skill
description: |
  Line one
  Line two
---
Content
"#;
        let (_, desc) = extract_frontmatter_identity(content);
        assert!(desc.is_some());
        let d = desc.unwrap();
        assert!(d.contains("Line one"));
        assert!(d.contains("Line two"));
    }

    #[test]
    fn extract_frontmatter_identity_crlf_line_endings() {
        // CRLF line endings (Windows-style)
        let content = "---\r\nname: test-skill\r\ndescription: CRLF test\r\n---\r\nContent";
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert_eq!(desc, Some("CRLF test".to_string()));

        // Mixed line endings
        let content = "---\nname: test-skill\r\ndescription: Mixed endings\n---\r\nContent";
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert_eq!(desc, Some("Mixed endings".to_string()));
    }

    #[test]
    fn extract_frontmatter_identity_very_long_description() {
        // Very long description (edge case)
        let long_desc = "A".repeat(10_000);
        let content = format!(
            "---\nname: test-skill\ndescription: {}\n---\nContent",
            long_desc
        );
        let (name, desc) = extract_frontmatter_identity(&content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert_eq!(desc, Some(long_desc));
    }

    #[test]
    fn extract_frontmatter_identity_whitespace_only() {
        // Whitespace-only descriptions are filtered out at extraction
        let content = r#"---
name: test-skill
description: "   "
---
Content
"#;
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        assert!(
            desc.is_none(),
            "Whitespace-only descriptions should return None"
        );
    }

    #[test]
    fn extract_frontmatter_identity_returns_both() {
        let content = "---\nname: my-skill\ndescription: Does stuff\n---\nBody";
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("my-skill".to_string()));
        assert_eq!(desc, Some("Does stuff".to_string()));
    }

    #[test]
    fn extract_frontmatter_identity_name_only() {
        let content = "---\nname: my-skill\n---\nBody";
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("my-skill".to_string()));
        assert!(desc.is_none());
    }

    #[test]
    fn extract_frontmatter_identity_no_frontmatter() {
        let content = "# Just markdown";
        let (name, desc) = extract_frontmatter_identity(content);
        assert!(name.is_none());
        assert!(desc.is_none());
    }

    #[test]
    fn discover_skills_includes_description() {
        let tmp = tempdir().unwrap();
        let skill_dir = tmp.path().join("test-skill");
        fs::create_dir_all(&skill_dir).unwrap();
        fs::write(
            skill_dir.join("SKILL.md"),
            r#"---
name: test-skill
description: A skill with a cached description
---

# Test Content
"#,
        )
        .unwrap();

        let roots = vec![SkillRoot {
            root: tmp.path().to_path_buf(),
            source: SkillSource::Codex,
        }];
        let skills = discover_skills(&roots, None).unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(
            skills[0].description,
            Some("A skill with a cached description".to_string())
        );
    }

    #[test]
    fn discover_skills_with_same_description() {
        // Multiple skills can have identical descriptions - they're independent
        // (different frontmatter names means they are distinct skills)
        let tmp = tempdir().unwrap();

        // Create two skills with the same description but different names
        let skill1_dir = tmp.path().join("skill-one");
        fs::create_dir_all(&skill1_dir).unwrap();
        fs::write(
            skill1_dir.join("SKILL.md"),
            r#"---
name: skill-one
description: Shared description for database operations
---
# Skill One
"#,
        )
        .unwrap();

        let skill2_dir = tmp.path().join("skill-two");
        fs::create_dir_all(&skill2_dir).unwrap();
        fs::write(
            skill2_dir.join("SKILL.md"),
            r#"---
name: skill-two
description: Shared description for database operations
---
# Skill Two
"#,
        )
        .unwrap();

        let roots = vec![SkillRoot {
            root: tmp.path().to_path_buf(),
            source: SkillSource::Codex,
        }];
        let skills = discover_skills(&roots, None).unwrap();

        assert_eq!(skills.len(), 2);
        // Both should have the same description
        let descriptions: Vec<_> = skills.iter().map(|s| &s.description).collect();
        assert!(descriptions
            .iter()
            .all(|d| *d == &Some("Shared description for database operations".to_string())));
    }

    #[test]
    fn extract_frontmatter_identity_multiword_matching() {
        // Test that multi-word descriptions are preserved correctly
        let content = r#"---
name: test-skill
description: Database query optimization and performance tuning
---
Content
"#;
        let (name, desc) = extract_frontmatter_identity(content);
        assert_eq!(name, Some("test-skill".to_string()));
        let d = desc.unwrap();

        // All words should be present
        assert!(d.contains("Database"));
        assert!(d.contains("query"));
        assert!(d.contains("optimization"));
        assert!(d.contains("performance"));
        assert!(d.contains("tuning"));

        // The exact phrase should be preserved
        assert_eq!(d, "Database query optimization and performance tuning");
    }

    // ============================================================
    // Jaccard similarity tests
    // ============================================================

    #[test]
    fn jaccard_similarity_identical() {
        assert!((jaccard_similarity("hello world", "hello world") - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn jaccard_similarity_disjoint() {
        assert!((jaccard_similarity("hello world", "foo bar")).abs() < f64::EPSILON);
    }

    #[test]
    fn jaccard_similarity_partial_overlap() {
        let sim = jaccard_similarity("hello world foo", "hello world bar");
        assert!(sim > 0.3 && sim < 0.7); // 2/4 = 0.5
    }

    #[test]
    fn jaccard_similarity_case_insensitive() {
        assert!((jaccard_similarity("Hello World", "hello world") - 1.0).abs() < f64::EPSILON);
    }

    #[test]
    fn jaccard_similarity_both_empty() {
        assert!((jaccard_similarity("", "")).abs() < f64::EPSILON);
    }

    // ============================================================
    // Frontmatter dedup integration tests
    // ============================================================

    #[test]
    fn frontmatter_dedup_same_name_similar_desc() {
        let tmp = tempdir().unwrap();

        let root_a = tmp.path().join("codex");
        fs::create_dir_all(root_a.join("plugin-a/commit")).unwrap();
        fs::write(
            root_a.join("plugin-a/commit/SKILL.md"),
            "---\nname: commit-messages\ndescription: Generate conventional commit messages\n---\nContent A",
        ).unwrap();

        let root_b = tmp.path().join("marketplace");
        fs::create_dir_all(root_b.join("sanctum/commit")).unwrap();
        fs::write(
            root_b.join("sanctum/commit/SKILL.md"),
            "---\nname: commit-messages\ndescription: Generate conventional commit messages for repos\n---\nContent B",
        ).unwrap();

        let roots = vec![
            SkillRoot {
                root: root_a,
                source: SkillSource::Codex,
            },
            SkillRoot {
                root: root_b,
                source: SkillSource::Marketplace,
            },
        ];

        let mut dup_log = vec![];
        let skills = discover_skills(&roots, Some(&mut dup_log)).unwrap();

        assert_eq!(skills.len(), 1, "Same fm name + similar desc should dedup");
        assert_eq!(dup_log.len(), 1);
        assert_eq!(skills[0].source, SkillSource::Codex);
    }

    #[test]
    fn frontmatter_dedup_same_name_different_desc() {
        let tmp = tempdir().unwrap();

        let root_a = tmp.path().join("codex");
        fs::create_dir_all(root_a.join("skill-a")).unwrap();
        fs::write(
            root_a.join("skill-a/SKILL.md"),
            "---\nname: deploy\ndescription: Deploy to production AWS servers\n---\nContent A",
        )
        .unwrap();

        let root_b = tmp.path().join("marketplace");
        fs::create_dir_all(root_b.join("skill-b")).unwrap();
        fs::write(
            root_b.join("skill-b/SKILL.md"),
            "---\nname: deploy\ndescription: Run local Docker containers for testing\n---\nContent B",
        ).unwrap();

        let roots = vec![
            SkillRoot {
                root: root_a,
                source: SkillSource::Codex,
            },
            SkillRoot {
                root: root_b,
                source: SkillSource::Marketplace,
            },
        ];

        let mut dup_log = vec![];
        let skills = discover_skills(&roots, Some(&mut dup_log)).unwrap();

        assert_eq!(
            skills.len(),
            2,
            "Same fm name but very different desc should keep both"
        );
        assert!(dup_log.is_empty());
    }

    #[test]
    fn frontmatter_dedup_one_missing_desc() {
        let tmp = tempdir().unwrap();

        let root_a = tmp.path().join("codex");
        fs::create_dir_all(root_a.join("skill-a")).unwrap();
        fs::write(
            root_a.join("skill-a/SKILL.md"),
            "---\nname: my-skill\ndescription: Does useful things\n---\nContent A",
        )
        .unwrap();

        let root_b = tmp.path().join("marketplace");
        fs::create_dir_all(root_b.join("skill-b")).unwrap();
        fs::write(
            root_b.join("skill-b/SKILL.md"),
            "---\nname: my-skill\n---\nContent B",
        )
        .unwrap();

        let roots = vec![
            SkillRoot {
                root: root_a,
                source: SkillSource::Codex,
            },
            SkillRoot {
                root: root_b,
                source: SkillSource::Marketplace,
            },
        ];

        let mut dup_log = vec![];
        let skills = discover_skills(&roots, Some(&mut dup_log)).unwrap();

        assert_eq!(
            skills.len(),
            2,
            "Same fm name + one missing desc should NOT dedup (can't compare semantically)"
        );
        assert_eq!(dup_log.len(), 0);
    }

    #[test]
    fn frontmatter_dedup_no_fm_name() {
        let tmp = tempdir().unwrap();

        let root_a = tmp.path().join("codex");
        fs::create_dir_all(root_a.join("skill-x")).unwrap();
        fs::write(
            root_a.join("skill-x/SKILL.md"),
            "---\ndescription: No name field here\n---\nContent A",
        )
        .unwrap();

        let root_b = tmp.path().join("marketplace");
        fs::create_dir_all(root_b.join("skill-y")).unwrap();
        fs::write(
            root_b.join("skill-y/SKILL.md"),
            "---\ndescription: No name field here either\n---\nContent B",
        )
        .unwrap();

        let roots = vec![
            SkillRoot {
                root: root_a,
                source: SkillSource::Codex,
            },
            SkillRoot {
                root: root_b,
                source: SkillSource::Marketplace,
            },
        ];

        let skills = discover_skills(&roots, None).unwrap();

        assert_eq!(skills.len(), 2, "Without fm name, only path dedup applies");
    }

    // ============================================================
    // Rule discovery tests
    // ============================================================

    #[test]
    fn discover_rules_from_user_hooks_dir() {
        let tmp = tempdir().unwrap();
        let hooks_dir = tmp.path().join(".claude").join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();
        fs::write(
            hooks_dir.join("pre-commit-lint.json"),
            r#"{"description": "Run linter", "command": "cargo clippy"}"#,
        )
        .unwrap();

        let rules = discover_rules(tmp.path(), None);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "pre-commit-lint");
        assert_eq!(rules[0].source, "user");
        assert_eq!(rules[0].category, RuleCategory::PreCommit);
        assert!(rules[0].enabled);
    }

    #[test]
    fn discover_rules_from_project_hooks_dir() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        fs::create_dir_all(&home).unwrap();

        let proj_hooks = project.join(".claude").join("hooks");
        fs::create_dir_all(&proj_hooks).unwrap();
        fs::write(
            proj_hooks.join("post-commit-notify.yaml"),
            "description: Notify on commit\ncommand: notify-send",
        )
        .unwrap();

        let rules = discover_rules(&home, Some(&project));
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "post-commit-notify");
        assert_eq!(rules[0].source, "project");
        assert_eq!(rules[0].category, RuleCategory::PostCommit);
    }

    #[test]
    fn discover_rules_from_hookify_dir() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        fs::create_dir_all(&home).unwrap();

        let hookify_dir = project.join(".hookify");
        fs::create_dir_all(&hookify_dir).unwrap();
        fs::write(
            hookify_dir.join("notification-slack.toml"),
            "description = \"Slack notification\"\ncommand = \"curl ...\"",
        )
        .unwrap();

        let rules = discover_rules(&home, Some(&project));
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "notification-slack");
        assert_eq!(rules[0].source, "hookify");
        assert_eq!(rules[0].category, RuleCategory::Notification);
    }

    #[test]
    fn discover_rules_combines_all_sources() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");

        // User hooks
        let user_hooks = home.join(".claude").join("hooks");
        fs::create_dir_all(&user_hooks).unwrap();
        fs::write(user_hooks.join("pre-push-check.json"), "{}").unwrap();

        // Project hooks
        let proj_hooks = project.join(".claude").join("hooks");
        fs::create_dir_all(&proj_hooks).unwrap();
        fs::write(proj_hooks.join("precommit-format.json"), "{}").unwrap();

        // Hookify rules
        let hookify_dir = project.join(".hookify");
        fs::create_dir_all(&hookify_dir).unwrap();
        fs::write(hookify_dir.join("prompt-validate.yml"), "{}").unwrap();

        let rules = discover_rules(&home, Some(&project));
        assert_eq!(rules.len(), 3);

        let sources: Vec<&str> = rules.iter().map(|r| r.source.as_str()).collect();
        assert!(sources.contains(&"user"));
        assert!(sources.contains(&"project"));
        assert!(sources.contains(&"hookify"));
    }

    /// A server started in the home directory has it as its project too, and
    /// listed every user rule a second time.
    #[test]
    fn discover_rules_lists_each_rule_once_when_the_project_is_the_home() {
        let tmp = tempdir().unwrap();
        let home = tmp.path().join("home");
        let hooks = home.join(".claude/hooks");
        fs::create_dir_all(&hooks).unwrap();
        fs::write(hooks.join("pre-push-check.json"), "{}").unwrap();
        fs::create_dir_all(home.join(".hookify")).unwrap();
        fs::write(home.join(".hookify/prompt-validate.yml"), "{}").unwrap();

        #[cfg(unix)]
        let link = {
            let link = tmp.path().join("link");
            std::os::unix::fs::symlink(&home, &link).unwrap();
            link
        };
        for project in [
            home.clone(),
            home.join("."),
            #[cfg(unix)]
            link,
        ] {
            let found: Vec<_> = discover_rules(&home, Some(&project))
                .into_iter()
                .map(|rule| (rule.name, rule.source))
                .collect();
            let expected = [("pre-push-check", "user"), ("prompt-validate", "hookify")]
                .map(|(name, source)| (name.to_string(), source.to_string()));
            assert_eq!(found, expected, "{}", project.display());
        }
    }

    #[test]
    fn discover_rules_skips_non_config_files() {
        let tmp = tempdir().unwrap();
        let hooks_dir = tmp.path().join(".claude").join("hooks");
        fs::create_dir_all(&hooks_dir).unwrap();
        fs::write(hooks_dir.join("readme.txt"), "not a rule").unwrap();
        fs::write(hooks_dir.join("script.sh"), "#!/bin/bash").unwrap();
        fs::write(hooks_dir.join("valid.json"), "{}").unwrap();

        let rules = discover_rules(tmp.path(), None);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].name, "valid");
    }

    #[test]
    fn discover_rules_empty_when_no_dirs_exist() {
        let tmp = tempdir().unwrap();
        let rules = discover_rules(tmp.path(), None);
        assert!(rules.is_empty());
    }

    #[test]
    fn infer_category_known_patterns() {
        assert_eq!(
            infer_category_from_name("pre-commit-lint"),
            RuleCategory::PreCommit
        );
        assert_eq!(
            infer_category_from_name("precommit-format"),
            RuleCategory::PreCommit
        );
        assert_eq!(
            infer_category_from_name("post-commit-notify"),
            RuleCategory::PostCommit
        );
        assert_eq!(
            infer_category_from_name("postcommit-hook"),
            RuleCategory::PostCommit
        );
        assert_eq!(
            infer_category_from_name("pre-push-check"),
            RuleCategory::PrePush
        );
        assert_eq!(
            infer_category_from_name("prepush-validate"),
            RuleCategory::PrePush
        );
        assert_eq!(
            infer_category_from_name("prompt-validate"),
            RuleCategory::PromptSubmit
        );
        assert_eq!(
            infer_category_from_name("on-submit-check"),
            RuleCategory::PromptSubmit
        );
        assert_eq!(
            infer_category_from_name("notification-slack"),
            RuleCategory::Notification
        );
    }

    #[test]
    fn infer_category_unknown_falls_back_to_other() {
        let cat = infer_category_from_name("custom-hook");
        assert_eq!(cat, RuleCategory::Other("custom-hook".to_string()));
    }

    fn skill_names(roots: &[SkillRoot]) -> Vec<String> {
        let mut names: Vec<String> = discover_skills(roots, None)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        names.sort();
        names
    }

    #[test]
    fn cursor_skills_root_lists_each_skill_md_under_its_own_name() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join(".cursor/skills");
        for dir in ["one", "two"] {
            fs::create_dir_all(root.join(dir).join("references")).unwrap();
            fs::write(root.join(dir).join("SKILL.md"), "# skill").unwrap();
            fs::write(root.join(dir).join("README.md"), "# readme").unwrap();
            fs::write(root.join(dir).join("references/notes.md"), "notes").unwrap();
        }
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Cursor,
        }];
        assert_eq!(skill_names(&roots), vec!["one/SKILL.md", "two/SKILL.md"]);
    }

    #[test]
    fn cursor_rules_root_names_rules_by_relative_path_without_extension() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join(".cursor/rules");
        fs::create_dir_all(root.join("a")).unwrap();
        fs::create_dir_all(root.join("b")).unwrap();
        fs::write(root.join("a/x.mdc"), "a").unwrap();
        fs::write(root.join("b/x.mdc"), "b").unwrap();
        fs::write(root.join("top.md"), "top").unwrap();
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Cursor,
        }];
        assert_eq!(skill_names(&roots), vec!["a/x", "b/x", "top"]);
    }

    #[test]
    fn discover_skills_keeps_a_skill_dir_named_like_a_build_dir() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("skills");
        for dir in ["build", "dist", "target", "vendor"] {
            fs::create_dir_all(root.join(dir)).unwrap();
            fs::write(root.join(dir).join("SKILL.md"), "x").unwrap();
        }
        // A heavy dir that holds no SKILL.md directly is still skipped.
        fs::create_dir_all(root.join("node_modules/pkg")).unwrap();
        fs::write(root.join("node_modules/pkg/SKILL.md"), "x").unwrap();
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Codex,
        }];
        assert_eq!(
            skill_names(&roots),
            vec![
                "build/SKILL.md",
                "dist/SKILL.md",
                "target/SKILL.md",
                "vendor/SKILL.md"
            ]
        );
    }

    #[test]
    fn discover_agents_ignores_an_agents_dir_above_the_root() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("agents/project");
        fs::create_dir_all(root.join("agents")).unwrap();
        fs::write(root.join("README.md"), "readme").unwrap();
        fs::write(root.join("agents/rev.md"), "agent").unwrap();
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Claude,
        }];
        let names: Vec<_> = discover_agents(&roots)
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, vec!["agents/rev.md"]);
    }

    #[test]
    fn discover_agents_lists_markdown_in_a_root_that_is_an_agents_dir() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join(".claude/agents");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("rev.md"), "agent").unwrap();
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Claude,
        }];
        let names: Vec<_> = discover_agents(&roots)
            .unwrap()
            .into_iter()
            .map(|a| a.name)
            .collect();
        assert_eq!(names, vec!["rev.md"]);
    }

    #[test]
    fn roots_follow_default_priority_and_include_cursor_skills() {
        let _env = no_copilot_env();
        let home = Path::new("/home/user");
        let roots = every_root(home);
        assert!(
            roots
                .iter()
                .any(|r| r.root == home.join(".cursor/skills") && r.source == SkillSource::Cursor),
            "{roots:?}"
        );
        let mut sources: Vec<SkillSource> = roots.into_iter().map(|r| r.source).collect();
        sources.dedup();
        assert_eq!(sources, default_priority());
    }

    #[test]
    fn discover_skills_reads_frontmatter_from_a_skill_past_the_size_cap() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("skills");
        fs::create_dir_all(root.join("big")).unwrap();
        let mut content = "---\nname: big\ndescription: large skill\n---\n".to_string();
        content.push_str(&"x".repeat(MAX_SKILL_FILE_BYTES as usize + 1));
        fs::write(root.join("big/SKILL.md"), content).unwrap();
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Codex,
        }];
        let skills = discover_skills(&roots, None).unwrap();
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].description.as_deref(), Some("large skill"));
    }

    #[test]
    fn read_prefix_stops_at_the_limit() {
        let tmp = tempdir().unwrap();
        let file = tmp.path().join("f");
        fs::write(&file, "abcdef").unwrap();
        assert_eq!(read_prefix(&file, 3).unwrap(), "abc");
        assert_eq!(read_prefix(&file, 100).unwrap(), "abcdef");
    }

    #[test]
    fn discover_rules_lists_rules_in_name_order() {
        let tmp = tempdir().unwrap();
        let hooks = tmp.path().join(".claude/hooks");
        fs::create_dir_all(&hooks).unwrap();
        for name in ["zeta", "alpha", "mid"] {
            fs::write(hooks.join(format!("{name}.json")), "{}").unwrap();
        }
        let names: Vec<_> = discover_rules(tmp.path(), None)
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, vec!["alpha", "mid", "zeta"]);
    }

    #[test]
    fn discover_skills_walks_each_root_in_name_order() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("skills");
        for name in ["zeta", "alpha", "mid"] {
            fs::create_dir_all(root.join(name)).unwrap();
            fs::write(root.join(name).join("SKILL.md"), "x").unwrap();
        }
        let roots = vec![SkillRoot {
            root,
            source: SkillSource::Codex,
        }];
        let names: Vec<_> = discover_skills(&roots, None)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert_eq!(
            names,
            vec!["alpha/SKILL.md", "mid/SKILL.md", "zeta/SKILL.md"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn discover_rules_warns_about_a_rule_file_it_cannot_read() {
        let tmp = tempdir().unwrap();
        let hooks = tmp.path().join(".claude/hooks");
        fs::create_dir_all(&hooks).unwrap();
        fs::write(hooks.join("bad.json"), b"\xff\xfe").unwrap();
        let messages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let subscriber = MessageCapture {
            level: tracing::Level::WARN,
            messages: messages.clone(),
        };
        let rules =
            tracing::subscriber::with_default(subscriber, || discover_rules(tmp.path(), None));
        assert!(rules.is_empty());
        let messages = messages.lock().unwrap();
        assert!(
            messages.iter().any(|m| m.contains("rule file")),
            "{messages:?}"
        );
    }

    #[test]
    fn rule_metadata_comes_from_the_json_keys() {
        let tmp = tempdir().unwrap();
        let hooks = tmp.path().join(".claude/hooks");
        fs::create_dir_all(&hooks).unwrap();
        fs::write(
            hooks.join("lint.json"),
            "{\n  \"runtime\": \"node\",\n  \"description\": \"Run linter\",\n  \"command\": \"cargo clippy\",\n  \"enabled\": false\n}",
        )
        .unwrap();
        let rules = discover_rules(tmp.path(), None);
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].description.as_deref(), Some("Run linter"));
        assert_eq!(rules[0].command.as_deref(), Some("cargo clippy"));
        assert!(!rules[0].enabled);
    }

    #[test]
    fn rule_metadata_comes_from_the_yaml_keys() {
        let tmp = tempdir().unwrap();
        let hooks = tmp.path().join(".claude/hooks");
        fs::create_dir_all(&hooks).unwrap();
        fs::write(
            hooks.join("lint.yaml"),
            "truncate: 3\ndescription: Run linter\ncommand: cargo clippy\n",
        )
        .unwrap();
        let rules = discover_rules(tmp.path(), None);
        assert_eq!(rules[0].description.as_deref(), Some("Run linter"));
        assert_eq!(rules[0].command.as_deref(), Some("cargo clippy"));
        assert!(rules[0].enabled);
    }

    #[test]
    fn extract_refs_from_agents_drops_tokens_shorter_than_three_chars() {
        let refs = extract_refs_from_agents("a bb ccc");
        assert!(!refs.contains("a"));
        assert!(!refs.contains("bb"));
        assert!(refs.contains("ccc"));
    }

    /// M457: the server and the REST/dashboard/CLI surfaces built their
    /// default roots two ways; only the server honoured
    /// `SKRILLS_INCLUDE_CLAUDE`.
    #[test]
    fn skill_roots_leave_out_claude_sources_unless_included() {
        let _env = no_copilot_env();
        let home = Path::new("/home/u");
        let labels = |settings: &RootSettings| -> Vec<String> {
            skill_roots(home, settings, &[])
                .iter()
                .map(|r| r.source.label())
                .collect()
        };

        let without = labels(&RootSettings::default());
        assert!(
            !without
                .iter()
                .any(|l| l == "claude" || l == "cache" || l == "marketplace"),
            "{without:?}"
        );

        let claude_only = labels(&RootSettings {
            include_claude: true,
            ..RootSettings::default()
        });
        assert!(claude_only.contains(&"claude".to_string()));
        assert!(claude_only.contains(&"cache".to_string()));
        assert!(!claude_only.contains(&"marketplace".to_string()));
    }

    /// Sync and `create-skill` write to `$COPILOT_HOME/skills`.
    #[test]
    fn copilot_home_is_a_copilot_root_listed_once() {
        let _env = no_copilot_env();
        let copilot_roots = |home: &Path| -> Vec<PathBuf> {
            skill_roots(home, &RootSettings::default(), &[])
                .into_iter()
                .filter(|r| r.source == SkillSource::Copilot)
                .map(|r| r.root)
                .collect()
        };
        let home = Path::new("/home/u");

        let _custom = skrills_test_utils::set_env_var("COPILOT_HOME", Some("/data/copilot-cli"));
        let roots = copilot_roots(home);
        assert_eq!(roots[0], Path::new("/data/copilot-cli/skills"));
        assert!(roots.contains(&home.join(".copilot/skills")), "{roots:?}");
        let labelled =
            skill_roots_or_default(&["/data/copilot-cli/skills".into()], &RootSettings::all());
        assert_eq!(labelled[0].source, SkillSource::Copilot);

        let _default = skrills_test_utils::set_env_var("COPILOT_HOME", Some("/home/u/.copilot"));
        let roots = copilot_roots(home);
        let legacy = home.join(".copilot/skills");
        assert_eq!(roots.iter().filter(|root| **root == legacy).count(), 1);
    }

    #[test]
    fn skill_roots_follow_the_manifest_priority_then_the_default_order() {
        let _env = no_copilot_env();
        let home = Path::new("/home/u");
        let settings = RootSettings {
            priority: Some(vec!["agent".into(), "cursor".into()]),
            ..RootSettings::default()
        };
        let extra = PathBuf::from("/extra");
        let roots = skill_roots(home, &settings, std::slice::from_ref(&extra));
        let labels: Vec<_> = roots.iter().map(|r| r.source.label()).collect();
        assert_eq!(&labels[..3], ["agent", "cursor", "codex"]);
        assert_eq!(roots.last().map(|r| &r.root), Some(&extra));
    }

    #[test]
    fn skill_roots_or_default_without_dirs_honours_the_settings() {
        let _env = no_copilot_env();
        let Some(home) = dirs::home_dir() else {
            return;
        };
        let claude = home.join(".claude/skills");

        let without = skill_roots_or_default(&[], &RootSettings::default());
        assert!(!without.iter().any(|r| r.root == claude), "{without:?}");
        let with = skill_roots_or_default(
            &[],
            &RootSettings {
                include_claude: true,
                ..RootSettings::default()
            },
        );
        assert!(with.iter().any(|r| r.root == claude), "{with:?}");
    }

    #[test]
    fn skill_roots_or_default_classifies_mirror_and_plugin_dirs() {
        let _env = no_copilot_env();
        let roots = skill_roots_or_default(
            &[
                PathBuf::from("/h/.claude/plugins/cache"),
                PathBuf::from("/h/.claude/plugins/marketplaces"),
                PathBuf::from("/h/.codex/skills-mirror"),
                PathBuf::from("/h/.agents/skills"),
                PathBuf::from("/h/.claude/skills"),
                PathBuf::from("/h/.cursor/skills"),
            ],
            &RootSettings::default(),
        );
        let sources: Vec<_> = roots.into_iter().map(|r| r.source).collect();
        assert_eq!(
            sources,
            vec![
                SkillSource::Cache,
                SkillSource::Marketplace,
                SkillSource::Mirror,
                SkillSource::Agent,
                SkillSource::Claude,
                SkillSource::Cursor,
            ]
        );
    }

    /// Cleanup has to see the newer version to call the older one old.
    #[test]
    fn every_copy_keeps_the_skills_discovery_deduplicates() {
        let tmp = tempdir().unwrap();
        let root = tmp.path().join("cache");
        for version in ["1.0.0", "2.0.0"] {
            let dir = root.join("m/p").join(version).join("skills/a");
            fs::create_dir_all(&dir).unwrap();
            fs::write(
                dir.join("SKILL.md"),
                "---\nname: a\ndescription: Does it\n---\n",
            )
            .unwrap();
        }
        let root = SkillRoot {
            root,
            source: SkillSource::Cache,
        };
        // Listed twice, as a `--skill-dir` that repeats a root would.
        let roots = [root.clone(), root];
        assert_eq!(discover_skills(&roots, None).unwrap().len(), 1);
        assert_eq!(discover_every_copy(&roots).unwrap().len(), 2);
    }
}
