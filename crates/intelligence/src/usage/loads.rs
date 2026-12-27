//! Skill loads: how often a skill entered an agent's context.
//!
//! A load counts only when the skill is not already in context. Loading it
//! again while it is still there is a duplicate; loading it after it was
//! dropped is a new load. A context starts empty (a new session, or a
//! subagent) and is emptied by a compaction, after which Claude Code names the
//! skills it put back in an `invoked_skills` attachment. Those stay loaded and
//! are not counted again. Codex records no such list, so its compactions
//! unload everything.
//!
//! A Claude tool call loads nothing until its result is seen: it may fail, and
//! a stored load is never withdrawn.

use super::claude_parser::{
    for_each_session_line, parse_timestamp, MAX_SESSION_FILES, MAX_SESSION_FILE_BYTES,
};
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tracing::warn;

/// The agent CLI a load was recorded by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Harness {
    /// Claude Code.
    Claude,
    /// Codex CLI.
    Codex,
}

impl Harness {
    /// Lowercase name, as stored and served.
    pub fn as_str(self) -> &'static str {
        match self {
            Harness::Claude => "claude",
            Harness::Codex => "codex",
        }
    }
}

/// One skill entering one context. Carries no prompt text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillLoad {
    /// Stable id of the transcript record, the same on every parse and in a
    /// forked session's copy of the history.
    pub event_key: String,
    /// Which CLI recorded it.
    pub harness: Harness,
    /// Session the load belongs to; a subagent's loads carry its parent's.
    pub session_id: String,
    /// Name from [`skill_identity`].
    pub skill: String,
    /// Unix time, or `None` when the record has no readable timestamp.
    pub loaded_at: Option<u64>,
}

/// Directories the CLIs load skills from. A `SKILL.md` read anywhere else is
/// someone editing or reviewing a skill, not loading one.
const INSTALL_DIRS: [&str; 5] = [".claude", ".codex", ".agents", ".cursor", ".copilot"];

/// Commands that print a file into the context.
const READ_COMMANDS: [&str; 8] = ["cat", "sed", "head", "tail", "nl", "bat", "less", "more"];

/// One name for a skill however it was referred to: `plugin:skill`, a slash
/// command, a `skill://` URI or the path of its `SKILL.md`.
///
/// A path under a plugin gives `plugin:skill`, the name Claude Code uses, so
/// the same skill compares equal across CLIs.
pub fn skill_identity(reference: &str) -> String {
    let reference = reference.trim().trim_start_matches('/');
    let is_uri = reference.starts_with("skill:");
    let is_path = reference.ends_with("SKILL.md");
    if !is_uri && !is_path {
        return reference.to_string();
    }
    let path = reference.split('?').next().unwrap_or(reference);
    let mut parts: Vec<&str> = path
        .split(['/', '\\'])
        .filter(|part| !part.is_empty())
        .collect();
    if parts.last() == Some(&"SKILL.md") {
        parts.pop();
    }
    let Some(name) = parts.pop() else {
        return reference.to_string();
    };
    let plugin = parts
        .iter()
        .rposition(|part| *part == "skills")
        .and_then(|at| plugin_before(&parts[..at]));
    match plugin {
        Some(plugin) => format!("{plugin}:{name}"),
        None => name.to_string(),
    }
}

/// The plugin directory that ends `parents`, skipping version directories.
/// `None` for a user or project skill, whose parent is a dot directory.
fn plugin_before<'a>(parents: &[&'a str]) -> Option<&'a str> {
    parents
        .iter()
        .rev()
        .find(|part| !is_version_dir(part))
        .copied()
        .filter(|part| !part.starts_with(['.', '~']) && !matches!(*part, "cache" | "plugins"))
}

/// `1.2.3`, a commit hash, `unknown`, or a plugin manager's temporary clone.
fn is_version_dir(part: &str) -> bool {
    let semver = part.contains('.')
        && part
            .trim_start_matches('v')
            .starts_with(|c: char| c.is_ascii_digit());
    let hash = part.len() >= 7
        && part.chars().all(|c| c.is_ascii_hexdigit())
        && part.contains(|c: char| c.is_ascii_digit());
    semver || hash || part == "unknown" || part.starts_with("temp_git_")
}

fn is_installed_skill_file(path: &str) -> bool {
    let mut parts = path.split(['/', '\\']);
    path.ends_with("SKILL.md")
        && !path.contains(['*', '$'])
        && parts.any(|part| INSTALL_DIRS.contains(&part))
        && parts.next() != Some("worktrees")
}

/// Decides which loads count, for one context.
struct Context {
    harness: Harness,
    session_id: String,
    loaded: HashSet<String>,
    loads: Vec<SkillLoad>,
    /// Tool calls without a result yet, by call id.
    pending: Vec<(String, SkillLoad)>,
}

impl Context {
    fn new(harness: Harness, session_id: String) -> Self {
        Self {
            harness,
            session_id,
            loaded: HashSet::new(),
            loads: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// The load of `reference`, or `None` if it names nothing or the skill is
    /// already in context. `id` is the transcript's own id for the record;
    /// `line` stands in when it has none.
    fn new_load(
        &self,
        reference: &str,
        id: Option<&str>,
        line: usize,
        at: Option<u64>,
    ) -> Option<SkillLoad> {
        let skill = skill_identity(reference);
        if skill.is_empty() || self.loaded.contains(&skill) {
            return None;
        }
        let harness = self.harness.as_str();
        let event_key = match id {
            Some(id) => format!("{harness}:{id}:{skill}"),
            None => format!("{harness}:{}:{line}:{skill}", self.session_id),
        };
        Some(SkillLoad {
            event_key,
            harness: self.harness,
            session_id: self.session_id.clone(),
            skill,
            loaded_at: at,
        })
    }

    /// Records a load unless the skill is already in context.
    fn load(&mut self, reference: &str, id: Option<&str>, line: usize, at: Option<u64>) {
        if let Some(load) = self.new_load(reference, id, line, at) {
            self.loaded.insert(load.skill.clone());
            self.loads.push(load);
        }
    }

    /// Holds a tool call's load until [`Self::result`]. The skill does not
    /// count as in context meanwhile, so an abandoned call hides no later one.
    fn call(&mut self, reference: &str, id: Option<&str>, line: usize, at: Option<u64>) {
        let Some(id) = id else {
            // No result could be matched to it.
            return self.load(reference, None, line, at);
        };
        if let Some(load) = self.new_load(reference, Some(id), line, at) {
            self.pending.push((id.to_string(), load));
        }
    }

    /// Ends the tool call `id`, counting its load unless it failed.
    fn result(&mut self, id: &str, failed: bool) {
        let Some(at) = self.pending.iter().position(|(call, _)| call == id) else {
            return;
        };
        let (_, load) = self.pending.remove(at);
        if !failed && self.loaded.insert(load.skill.clone()) {
            self.loads.push(load);
        }
    }

    fn compacted(&mut self) {
        self.loaded.clear();
    }

    fn reattached(&mut self, reference: &str) {
        self.loaded.insert(skill_identity(reference));
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn timestamp(entry: &Value) -> Option<u64> {
    Some(parse_timestamp(text(entry, "timestamp"))).filter(|at| *at > 0)
}

/// What one transcript holds.
struct FileLoads {
    loads: Vec<SkillLoad>,
    /// Calls with no result: still running, or abandoned.
    unconfirmed: Vec<SkillLoad>,
    /// Time of the earliest record, whether or not it loaded anything.
    first_record: Option<u64>,
}

fn earliest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    a.into_iter().chain(b).min()
}

fn claude_file_loads(path: &Path, session_id: String) -> Result<FileLoads> {
    let mut context = Context::new(Harness::Claude, session_id);
    // A slash command whose expansion has not been seen yet: name and uuid.
    let mut pending: Option<(String, Option<String>)> = None;
    let mut line = 0usize;
    let mut first_record = None;
    for_each_session_line(path, MAX_SESSION_FILE_BYTES, |raw| {
        line += 1;
        let Ok(entry) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        first_record = earliest(first_record, timestamp(&entry));
        match text(&entry, "type") {
            Some("system") => {
                pending = None;
                if text(&entry, "subtype") == Some("compact_boundary") {
                    context.compacted();
                }
            }
            Some("attachment") => {
                let attachment = &entry["attachment"];
                if text(attachment, "type") == Some("invoked_skills") {
                    for skill in attachment["skills"].as_array().into_iter().flatten() {
                        if let Some(name) = text(skill, "name") {
                            context.reattached(name);
                        }
                    }
                }
            }
            Some("user") => {
                let content = &entry["message"]["content"];
                // Only a command that expands into a prompt loads anything;
                // `/clear` or `/model` is not followed by a meta message.
                if let Some((name, uuid)) = pending.take() {
                    if entry["isMeta"] == true {
                        context.load(&name, uuid.as_deref(), line, timestamp(&entry));
                    }
                }
                if let Some(name) = content.as_str().and_then(slash_command) {
                    pending = Some((name, text(&entry, "uuid").map(str::to_string)));
                }
                for block in content.as_array().into_iter().flatten() {
                    if let Some(id) = text(block, "tool_use_id") {
                        context.result(id, block["is_error"] == true);
                    }
                    // A preloaded skill has no tool call, only this record.
                    if entry["isMeta"] == true {
                        if let Some(name) = text(block, "text").and_then(slash_command) {
                            context.load(&name, text(&entry, "uuid"), line, timestamp(&entry));
                        }
                    }
                }
            }
            Some("assistant") => {
                pending = None;
                let blocks = entry["message"]["content"].as_array();
                for block in blocks.into_iter().flatten() {
                    if let Some(reference) = claude_tool_skill(block) {
                        context.call(reference, text(block, "id"), line, timestamp(&entry));
                    }
                }
            }
            // Anything else, such as an `api-request-blob`, repeats messages
            // already recorded.
            _ => {}
        }
    })?;
    Ok(FileLoads {
        loads: context.loads,
        unconfirmed: context.pending.into_iter().map(|(_, load)| load).collect(),
        first_record,
    })
}

/// The command in a typed slash command's record.
fn slash_command(content: &str) -> Option<String> {
    if !content.trim_start().starts_with("<command-") {
        return None;
    }
    let (_, rest) = content.split_once("<command-name>")?;
    let (name, _) = rest.split_once("</command-name>")?;
    Some(name.trim().to_string())
}

/// The skill a Claude tool call loads, if it loads one.
fn claude_tool_skill(block: &Value) -> Option<&str> {
    if text(block, "type") != Some("tool_use") {
        return None;
    }
    let input = &block["input"];
    if let Some(uri) = text(input, "uri").filter(|uri| uri.starts_with("skill://")) {
        return Some(uri);
    }
    match text(block, "name")? {
        "Skill" => text(input, "skill"),
        "Read" => text(input, "file_path").filter(|path| is_installed_skill_file(path)),
        _ => None,
    }
}

fn codex_file_loads(path: &Path, session_id: String) -> Result<FileLoads> {
    let mut context = Context::new(Harness::Codex, session_id);
    let mut line = 0usize;
    let mut first_record = None;
    for_each_session_line(path, MAX_SESSION_FILE_BYTES, |raw| {
        line += 1;
        let Ok(entry) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        first_record = earliest(first_record, timestamp(&entry));
        let payload = &entry["payload"];
        let kind = text(payload, "type");
        if text(&entry, "type") == Some("compacted") || kind == Some("context_compacted") {
            context.compacted();
            return;
        }
        if kind != Some("function_call") {
            return;
        }
        // Arguments are recorded as a JSON-encoded string.
        let Some(args) =
            text(payload, "arguments").and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        else {
            return;
        };
        let id = text(payload, "call_id");
        let at = timestamp(&entry);
        if let Some(uri) = text(&args, "uri").filter(|uri| uri.starts_with("skill://")) {
            context.load(uri, id, line, at);
        }
        let command = args.get("cmd").or_else(|| args.get("command"));
        let command = match command {
            Some(Value::String(command)) => command.clone(),
            Some(Value::Array(argv)) => {
                let argv: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
                // `["bash", "-lc", "cat x"]` holds the script last.
                match argv.as_slice() {
                    [_, flag, script] if flag.starts_with('-') => (*script).to_string(),
                    _ => argv.join(" "),
                }
            }
            _ => return,
        };
        for path in skill_files_read(&command) {
            context.load(path, id, line, at);
        }
    })?;
    Ok(FileLoads {
        loads: context.loads,
        unconfirmed: Vec::new(),
        first_record,
    })
}

/// Installed `SKILL.md` files that a shell command prints. Codex has no skill
/// tool; it loads a skill by reading the file.
fn skill_files_read(command: &str) -> Vec<&str> {
    let mut files = Vec::new();
    for step in command.split(['|', ';', '&', '\n']) {
        let mut words = step
            .split_whitespace()
            .map(|word| word.trim_matches(['"', '\'']));
        if !words.next().is_some_and(|w| READ_COMMANDS.contains(&w)) {
            continue;
        }
        let words: Vec<&str> = words.collect();
        // `sed -i` edits; `cat > SKILL.md` writes.
        if words
            .iter()
            // `2>` only silences errors; splitting on `&` leaves `2>&1` as `2>`.
            .any(|w| {
                w.starts_with("-i")
                    || (w.contains('>') && !w.starts_with("2>"))
                    || w.starts_with("<<")
            })
        {
            continue;
        }
        files.extend(words.into_iter().filter(|w| is_installed_skill_file(w)));
    }
    files
}

/// Finds loads in the transcripts under a home directory, reading each file
/// again only once it has changed.
#[derive(Debug, Default)]
pub struct LoadScanner {
    done: HashMap<PathBuf, (SystemTime, u64)>,
    unconfirmed: HashMap<PathBuf, Vec<SkillLoad>>,
    history_starts: HashMap<Harness, u64>,
}

impl LoadScanner {
    /// Tool calls seen with no result yet, as of the last scan. They are not
    /// stored, but a caller about to delete skills should count them as uses.
    pub fn unconfirmed(&self) -> impl Iterator<Item = &SkillLoad> {
        self.unconfirmed.values().flatten()
    }

    /// The time of each CLI's earliest record read: how far back the lack of a
    /// load says anything.
    pub fn history_starts(&self) -> impl Iterator<Item = (Harness, u64)> + '_ {
        self.history_starts
            .iter()
            .map(|(&harness, &at)| (harness, at))
    }

    /// Passes each new or changed transcript's loads to `store`.
    ///
    /// A file counts as read only once `store` succeeds, so a failed write is
    /// retried by the next scan. An unreadable file is logged and skipped.
    ///
    /// # Errors
    /// Returns the first error from `store`.
    pub fn scan(
        &mut self,
        home: &Path,
        mut store: impl FnMut(&[SkillLoad]) -> Result<()>,
    ) -> Result<()> {
        let mut files = transcripts(&home.join(".claude/projects"), Harness::Claude);
        files.extend(transcripts(&home.join(".codex/sessions"), Harness::Codex));
        // Oldest first, so a session is stored before a fork that copies it.
        files.sort_by_key(|file| file.stamp);
        for file in files {
            if self.done.get(&file.path) == Some(&file.stamp) {
                continue;
            }
            let session = session_id(&file.path);
            let loads = match file.harness {
                Harness::Claude => claude_file_loads(&file.path, session),
                Harness::Codex => codex_file_loads(&file.path, session),
            };
            let found = match loads {
                Ok(found) => found,
                Err(e) => {
                    warn!(path = %file.path.display(), error = %e, "Skipping unreadable session file");
                    continue;
                }
            };
            if let Some(at) = found.first_record {
                self.history_starts
                    .entry(file.harness)
                    .and_modify(|start| *start = at.min(*start))
                    .or_insert(at);
            }
            self.unconfirmed
                .insert(file.path.clone(), found.unconfirmed);
            if !found.loads.is_empty() {
                store(&found.loads)?;
            }
            self.done.insert(file.path, file.stamp);
        }
        Ok(())
    }
}

struct Transcript {
    path: PathBuf,
    stamp: (SystemTime, u64),
    harness: Harness,
}

/// The newest `MAX_SESSION_FILES` transcripts under `root`.
fn transcripts(root: &Path, harness: Harness) -> Vec<Transcript> {
    if !root.exists() {
        return Vec::new();
    }
    let mut files: Vec<Transcript> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|entry| match entry {
            Ok(entry) => Some(entry),
            Err(e) => {
                warn!(dir = %root.display(), error = %e, "Skipping unreadable session entry");
                None
            }
        })
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok().filter(|meta| meta.is_file())?;
            Some(Transcript {
                stamp: (meta.modified().ok()?, meta.len()),
                path: entry.into_path(),
                harness,
            })
        })
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.stamp));
    if files.len() > MAX_SESSION_FILES {
        warn!(
            limit = MAX_SESSION_FILES,
            found = files.len(),
            "Session file limit reached; oldest sessions not read"
        );
        files.truncate(MAX_SESSION_FILES);
    }
    files
}

/// The session a transcript belongs to: its file name, or for a subagent
/// (`<session>/subagents/**/agent-*.jsonl`) the parent session's.
fn session_id(path: &Path) -> String {
    path.ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "subagents"))
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .or_else(|| path.file_stem())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "loads_tests.rs"]
mod tests;
