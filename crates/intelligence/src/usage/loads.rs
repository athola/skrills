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
//! A tool call loads nothing until its result is seen: it may fail, and a
//! stored load is never withdrawn.

use super::claude_parser::{parse_timestamp, MAX_SESSION_FILES};
use super::shell_reads::{skill_files_in_argv, skill_files_in_script};
use super::CliDirs;
use anyhow::{bail, Result};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tracing::warn;

/// Longer lines are skipped: each is held in memory whole. Transcripts have no
/// limit of their own, since they are streamed.
const MAX_LINE_BYTES: u64 = 32 * 1024 * 1024;

/// Lines looked at for the time a transcript starts.
const MAX_LINES_TO_FIRST_RECORD: usize = 200;

/// Part of each file's stamp. Raise it when this module reads more, or
/// differently, so that transcripts already read are read again.
const READER_VERSION: u32 = 1;

/// The agent CLI a load was recorded by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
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

    /// Name to show to people.
    pub fn display_name(self) -> &'static str {
        match self {
            Harness::Claude => "Claude Code",
            Harness::Codex => "Codex",
        }
    }
}

/// One skill entering one context. Carries no prompt text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillLoad {
    /// Stable id of the transcript record, the same on every parse. A forked
    /// session's copy of the record has the same one if the record has an id
    /// of its own, as every tool call and message does.
    pub event_key: String,
    /// Which CLI recorded it.
    pub harness: Harness,
    /// Session the load belongs to; a subagent's loads carry its parent's.
    pub session_id: String,
    /// Name from [`installed_skill_identity`].
    pub skill: String,
    /// Unix time, or `None` when the record has no readable timestamp.
    pub loaded_at: Option<u64>,
}

/// Directories the CLIs load skills from. A `SKILL.md` read anywhere else is
/// someone editing or reviewing a skill, not loading one.
const INSTALL_DIRS: [&str; 5] = [".claude", ".codex", ".agents", ".cursor", ".copilot"];

/// File sync puts in each skill directory it writes.
const SYNCED_MARKER: &str = ".skrills-synced";
/// Starts the marker's line that names the plugin a skill was copied from.
const MARKER_PLUGIN: &str = "plugin=";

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

/// [`skill_identity`], corrected by what this machine knows: the plugin of a
/// synced copy, and the CLI directories that have another name.
///
/// Sync writes `pensive:api-review` to `~/.agents/skills/api-review`, and only
/// the marker beside the file says which plugin that came from.
pub fn installed_skill_identity(reference: &str, dirs: &CliDirs) -> String {
    name_with_plugin(
        directory_identity(reference, dirs),
        &synced_copy(reference, dirs),
    )
}

/// [`skill_identity`], which would take a CLI directory without a leading dot
/// for a plugin: `CODEX_HOME=/data/codex` holds `/data/codex/skills/x`.
fn directory_identity(reference: &str, dirs: &CliDirs) -> String {
    let identity = skill_identity(reference);
    let file = expand_home(reference, dirs);
    // The nearest `skills` names the plugin: one can be inside the CLI's own.
    let skills = file
        .ancestors()
        .skip(1)
        .find(|dir| dir.file_name().is_some_and(|name| name == "skills"));
    let is_cli_dir = |dir: &Path| dir == dirs.claude || dir == dirs.codex;
    match identity.split_once(':') {
        Some((_, name)) if skills.and_then(Path::parent).is_some_and(is_cli_dir) => {
            name.to_string()
        }
        _ => identity,
    }
}

/// The path with a leading `~` replaced.
fn expand_home(path: &str, dirs: &CliDirs) -> PathBuf {
    match path.strip_prefix('~') {
        Some(rest) => dirs.home.join(rest.trim_start_matches(['/', '\\'])),
        None => PathBuf::from(path),
    }
}

/// Every name the loads of the skill at `path` may be recorded under: that of
/// its directory and that of its frontmatter, with the plugin where there is
/// one. Transcripts name a skill by either, and a copy also without its plugin.
pub fn skill_load_names(
    path: &Path,
    frontmatter_name: Option<&str>,
    dirs: &CliDirs,
) -> Vec<String> {
    let path = path.to_string_lossy();
    let identity = installed_skill_identity(&path, dirs);
    let plain = directory_identity(&path, dirs);
    let mut names = vec![identity.clone(), plain.clone()];
    if let Some(name) = frontmatter_name.map(str::trim).filter(|n| !n.is_empty()) {
        if let Some((plugin, _)) = identity.split_once(':').filter(|_| !name.contains(':')) {
            names.push(format!("{plugin}:{name}"));
        }
        if name.contains(':') || !plain.contains(':') {
            names.push(name.to_string());
        }
    }
    let mut seen = HashSet::new();
    names.retain(|name| seen.insert(name.clone()));
    names
}

/// What the marker beside a skill file says.
#[derive(Debug, PartialEq, Eq)]
enum SyncedCopy {
    /// No marker: the skill is not a copy.
    No,
    /// A copy whose plugin, if it has one, is not named: a sync before plugins
    /// were recorded wrote it, or it has none.
    Unnamed,
    Of(String),
}

fn synced_copy(reference: &str, dirs: &CliDirs) -> SyncedCopy {
    let file = expand_home(reference, dirs);
    // Looking at `\\server\share` makes Windows sign in to that server, and
    // a transcript can hold any path.
    let on_network = reference.starts_with(['/', '\\']) && reference[1..].starts_with(['/', '\\']);
    if on_network
        && ![&dirs.home, &dirs.claude, &dirs.codex]
            .iter()
            .any(|dir| file.starts_with(dir))
    {
        return SyncedCopy::No;
    }
    // A relative path is relative to a directory that is not known here.
    let Some(dir) = file
        .parent()
        .filter(|_| file.is_absolute() && file.file_name().is_some_and(|name| name == "SKILL.md"))
    else {
        return SyncedCopy::No;
    };
    let marker = dir.join(SYNCED_MARKER);
    if !marker.is_file() {
        return SyncedCopy::No;
    }
    let mut text = Vec::new();
    let read = File::open(&marker).and_then(|file| file.take(4096).read_to_end(&mut text));
    if let Err(e) = read {
        warn!(path = %marker.display(), error = %e, "Could not read which plugin a skill is from");
    }
    String::from_utf8_lossy(&text)
        .lines()
        .find_map(|line| line.strip_prefix(MARKER_PLUGIN))
        .map(str::trim)
        .filter(|plugin| !plugin.is_empty() && !plugin.contains([':', '/', '\\']))
        .map_or(SyncedCopy::Unnamed, |plugin| {
            SyncedCopy::Of(plugin.to_string())
        })
}

fn name_with_plugin(identity: String, copy: &SyncedCopy) -> String {
    match copy {
        SyncedCopy::Of(plugin) if !identity.contains(':') => format!("{plugin}:{identity}"),
        _ => identity,
    }
}

fn is_installed_skill_file(path: &str, dirs: &CliDirs) -> bool {
    let mut parts = path.split(['/', '\\']);
    if parts.clone().next_back() != Some("SKILL.md") || path.contains(['*', '$']) {
        return false;
    }
    // `CLAUDE_CONFIG_DIR` and `CODEX_HOME` can have any name.
    let file = expand_home(path, dirs);
    let in_custom_dir = [&dirs.claude, &dirs.codex].into_iter().any(|dir| {
        ["skills", "plugins"]
            .iter()
            .any(|sub| file.starts_with(dir.join(sub)))
    });
    in_custom_dir
        || (parts.any(|part| INSTALL_DIRS.contains(&part)) && parts.next() != Some("worktrees"))
}

/// Decides which loads count, for one context.
struct Context<'a> {
    harness: Harness,
    dirs: &'a CliDirs,
    session_id: String,
    loaded: HashSet<String>,
    loads: Vec<SkillLoad>,
    /// Tool calls without a result yet, by call id.
    pending: Vec<(String, SkillLoad)>,
    /// Whether a skill read may be a plugin's whose name a later sync adds.
    unnamed_copy: bool,
}

impl<'a> Context<'a> {
    fn new(harness: Harness, dirs: &'a CliDirs, session_id: String) -> Self {
        Self {
            harness,
            dirs,
            session_id,
            loaded: HashSet::new(),
            loads: Vec::new(),
            pending: Vec::new(),
            unnamed_copy: false,
        }
    }

    /// The load of `reference`, or `None` if it names nothing or the skill is
    /// already in context. `id` is the transcript's own id for the record;
    /// `line` stands in when it has none.
    fn new_load(
        &mut self,
        reference: &str,
        id: Option<&str>,
        line: usize,
        at: Option<u64>,
    ) -> Option<SkillLoad> {
        let identity = skill_identity(reference);
        let copy = synced_copy(reference, self.dirs);
        self.unnamed_copy |= copy == SyncedCopy::Unnamed;
        let harness = self.harness.as_str();
        // From the reference alone: the key has to stay the same when a sync
        // names the copy's plugin or a CLI's directory moves.
        let event_key = match id {
            Some(id) => format!("{harness}:{id}:{identity}"),
            None => format!("{harness}:{}:{line}:{identity}", self.session_id),
        };
        let skill = name_with_plugin(directory_identity(reference, self.dirs), &copy);
        if skill.is_empty() || self.loaded.contains(&skill) {
            return None;
        }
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

    /// Ends the tool call `id`, counting its loads unless it failed. One shell
    /// command can read several skills.
    fn result(&mut self, id: &str, failed: bool) {
        let ended = self.pending.extract_if(.., |(call, _)| call == id);
        for (_, load) in ended {
            if !failed && self.loaded.insert(load.skill.clone()) {
                self.loads.push(load);
            }
        }
    }

    fn compacted(&mut self) {
        self.loaded.clear();
    }

    fn reattached(&mut self, reference: &str) {
        self.loaded.insert(skill_identity(reference));
    }

    fn into_file_loads(self, first_record: Option<u64>, long_lines: usize) -> FileLoads {
        FileLoads {
            loads: self.loads,
            unconfirmed: self.pending.into_iter().map(|(_, load)| load).collect(),
            first_record,
            long_lines,
            unnamed_copy: self.unnamed_copy,
        }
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
    /// Lines skipped for their length.
    long_lines: usize,
    /// See [`Context::unnamed_copy`].
    unnamed_copy: bool,
}

/// Calls `on_line` with each non-blank line of the transcript at `path` until
/// it breaks. Returns how many lines were skipped for being over `max_line`
/// bytes; no more than that is held at once.
///
/// Invalid UTF-8 is replaced, so it costs its line at most. Only what the file
/// held when it was opened is read, so one that keeps growing ends.
fn for_each_line(
    path: &Path,
    max_line: u64,
    mut on_line: impl FnMut(&str) -> ControlFlow<()>,
) -> Result<usize> {
    // Checked before opening: opening a FIFO blocks until something writes.
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        bail!("not a regular file");
    }
    let mut reader = BufReader::new(File::open(path)?.take(meta.len()));
    let mut line = Vec::new();
    let mut skipped = 0;
    loop {
        line.clear();
        let read = reader
            .by_ref()
            .take(max_line + 1)
            .read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(skipped);
        }
        if read as u64 > max_line && !line.ends_with(b"\n") {
            reader.skip_until(b'\n')?;
            skipped += 1;
            continue;
        }
        let text = String::from_utf8_lossy(&line);
        if !text.trim().is_empty() && on_line(&text).is_break() {
            return Ok(skipped);
        }
    }
}

/// The time of the first dated record near the start of a transcript.
fn first_record_time(path: &Path) -> Option<u64> {
    let mut first = None;
    let mut lines = 0;
    // An unreadable file is reported when it is read for its loads.
    let _ = for_each_line(path, MAX_LINE_BYTES, |raw| {
        lines += 1;
        first = serde_json::from_str::<Value>(raw)
            .ok()
            .and_then(|entry| timestamp(&entry));
        match first.is_some() || lines == MAX_LINES_TO_FIRST_RECORD {
            true => ControlFlow::Break(()),
            false => ControlFlow::Continue(()),
        }
    });
    first
}

fn earliest(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    a.into_iter().chain(b).min()
}

fn claude_file_loads(path: &Path, dirs: &CliDirs, session_id: String) -> Result<FileLoads> {
    let mut context = Context::new(Harness::Claude, dirs, session_id);
    // A slash command whose expansion has not been seen yet: name and uuid.
    let mut pending: Option<(String, Option<String>)> = None;
    let mut line = 0usize;
    let mut first_record = None;
    let long_lines = for_each_line(path, MAX_LINE_BYTES, |raw| {
        line += 1;
        let Ok(entry) = serde_json::from_str::<Value>(raw) else {
            return ControlFlow::Continue(());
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
                    if let Some(reference) = claude_tool_skill(block, dirs) {
                        context.call(reference, text(block, "id"), line, timestamp(&entry));
                    }
                }
            }
            // Anything else, such as an `api-request-blob`, repeats messages
            // already recorded.
            _ => {}
        }
        ControlFlow::Continue(())
    })?;
    Ok(context.into_file_loads(first_record, long_lines))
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
fn claude_tool_skill<'a>(block: &'a Value, dirs: &CliDirs) -> Option<&'a str> {
    if text(block, "type") != Some("tool_use") {
        return None;
    }
    let input = &block["input"];
    if let Some(uri) = text(input, "uri").filter(|uri| uri.starts_with("skill://")) {
        return Some(uri);
    }
    match text(block, "name")? {
        "Skill" => text(input, "skill"),
        "Read" => text(input, "file_path").filter(|path| is_installed_skill_file(path, dirs)),
        _ => None,
    }
}

fn codex_file_loads(path: &Path, dirs: &CliDirs, session_id: String) -> Result<FileLoads> {
    let mut context = Context::new(Harness::Codex, dirs, session_id);
    let mut line = 0usize;
    let mut first_record = None;
    let long_lines = for_each_line(path, MAX_LINE_BYTES, |raw| {
        line += 1;
        let Ok(entry) = serde_json::from_str::<Value>(raw) else {
            return ControlFlow::Continue(());
        };
        first_record = earliest(first_record, timestamp(&entry));
        let payload = &entry["payload"];
        let id = text(payload, "call_id");
        match text(payload, "type") {
            Some("context_compacted") => context.compacted(),
            _ if text(&entry, "type") == Some("compacted") => context.compacted(),
            Some("function_call") => {
                for reference in codex_call_skills(payload, dirs) {
                    context.call(&reference, id, line, timestamp(&entry));
                }
            }
            Some("function_call_output") => {
                if let Some(id) = id {
                    context.result(id, codex_call_failed(&payload["output"]));
                }
            }
            _ => {}
        }
        ControlFlow::Continue(())
    })?;
    Ok(context.into_file_loads(first_record, long_lines))
}

/// The skills a Codex tool call loads, by URI or by reading their files.
fn codex_call_skills(payload: &Value, dirs: &CliDirs) -> Vec<String> {
    // Arguments are recorded as a JSON-encoded string.
    let Some(args) =
        text(payload, "arguments").and_then(|raw| serde_json::from_str::<Value>(raw).ok())
    else {
        return Vec::new();
    };
    if let Some(uri) = text(&args, "uri").filter(|uri| uri.starts_with("skill://")) {
        return vec![uri.to_string()];
    }
    let workdir = text(&args, "workdir");
    let mut files = match args.get("cmd").or_else(|| args.get("command")) {
        Some(Value::String(command)) => skill_files_in_script(command, workdir),
        Some(Value::Array(argv)) => {
            let argv: Vec<&str> = argv.iter().filter_map(Value::as_str).collect();
            skill_files_in_argv(&argv, workdir)
        }
        _ => Vec::new(),
    };
    files.retain(|file| is_installed_skill_file(file, dirs));
    files
}

/// Whether a Codex tool's output says that the call failed. Output that gives
/// no status counts as success: the command ran, and may still be running.
fn codex_call_failed(output: &Value) -> bool {
    if output["success"] == false {
        return true;
    }
    let text = match output {
        Value::String(text) => text.as_str(),
        // A list of parts, the first of which starts with the header.
        parts => text(&parts[0], "text").unwrap_or_default(),
    };
    if text.starts_with('{') {
        let code = serde_json::from_str::<Value>(text)
            .ok()
            .and_then(|output| output["metadata"]["exit_code"].as_i64());
        return code.is_some_and(|code| code != 0);
    }
    if CODEX_FAILURES.iter().any(|start| text.starts_with(start)) {
        return true;
    }
    // Only the header: the file printed after it can say anything.
    text.lines()
        .take_while(|line| CODEX_HEADER.iter().any(|start| line.starts_with(start)))
        .find_map(|line| {
            line.strip_prefix("Process exited with code ")
                .or_else(|| line.strip_prefix("Exit code: "))
        })
        .and_then(|code| code.trim().parse::<i64>().ok())
        .is_some_and(|code| code != 0)
}

/// How the lines before a command's output start.
const CODEX_HEADER: [&str; 6] = [
    "Chunk ID: ",
    "Wall time: ",
    "Process ",
    "Exit code: ",
    "Original token count: ",
    "Total output lines: ",
];

/// How the output starts when the tool itself could not do its work.
const CODEX_FAILURES: [&str; 4] = [
    "exec_command failed",
    "tool call error",
    "resources/read failed",
    "execution error",
];

/// Finds loads in the transcripts of both CLIs, reading each file again only
/// once it has changed.
#[derive(Debug, Default)]
pub struct LoadScanner {
    /// The stamp of each file as it was last read.
    done: HashMap<PathBuf, String>,
    newly_read: Vec<(PathBuf, String)>,
    unconfirmed: HashMap<PathBuf, Vec<SkillLoad>>,
    unread: BTreeMap<PathBuf, String>,
    history_starts: HashMap<Harness, u64>,
}

impl LoadScanner {
    /// A scanner that skips the files in `read`, unless they have changed since
    /// [`Self::take_newly_read`] gave them. [`Self::history_starts`] does not
    /// cover the files it skips.
    pub fn resume(read: impl IntoIterator<Item = (PathBuf, String)>) -> Self {
        Self {
            done: read.into_iter().collect(),
            ..Self::default()
        }
    }

    /// The files read in full since the last call, each with a stamp, for
    /// [`Self::resume`] after a restart. Save them only once their loads are
    /// saved.
    ///
    /// Files that a restart should read again are left out: those with an
    /// unfinished call or an unread line, and those that name a synced copy
    /// whose plugin a later sync may record.
    pub fn take_newly_read(&mut self) -> Vec<(PathBuf, String)> {
        std::mem::take(&mut self.newly_read)
    }

    /// Tool calls seen with no result yet, as of the last scan. They are not
    /// stored, but a caller about to delete skills should count them as uses.
    pub fn unconfirmed(&self) -> impl Iterator<Item = &SkillLoad> {
        self.unconfirmed.values().flatten()
    }

    /// Transcripts, and directories of them, that the last scan could not read
    /// in full, each with the reason. A use recorded there is not known.
    ///
    /// Each scan tries an unreadable file again, and one that is then read in
    /// full is no longer listed.
    pub fn unread(&self) -> impl Iterator<Item = (&Path, &str)> {
        self.unread
            .iter()
            .map(|(path, reason)| (path.as_path(), reason.as_str()))
    }

    /// The time of each CLI's earliest record read: how far back the lack of a
    /// load says anything.
    pub fn history_starts(&self) -> impl Iterator<Item = (Harness, u64)> + '_ {
        self.history_starts
            .iter()
            .map(|(&harness, &at)| (harness, at))
    }

    /// [`Self::scan_dirs`] for the directories the environment selects.
    ///
    /// # Errors
    /// Returns the first error from `store`.
    pub fn scan(
        &mut self,
        home: &Path,
        store: impl FnMut(&[SkillLoad]) -> Result<()>,
    ) -> Result<()> {
        self.scan_dirs(&CliDirs::from_env(home), store)
    }

    /// Passes each new or changed transcript's loads to `store`.
    ///
    /// A file counts as read only once `store` succeeds, so a failed write is
    /// retried by the next scan. An unreadable file is listed by
    /// [`Self::unread`] and skipped.
    ///
    /// # Errors
    /// Returns the first error from `store`.
    pub fn scan_dirs(
        &mut self,
        dirs: &CliDirs,
        mut store: impl FnMut(&[SkillLoad]) -> Result<()>,
    ) -> Result<()> {
        let mut unlisted = BTreeMap::new();
        let mut files = transcripts(&dirs.claude_transcripts(), Harness::Claude, &mut unlisted);
        files.extend(transcripts(
            &dirs.codex_transcripts(),
            Harness::Codex,
            &mut unlisted,
        ));
        let listed: HashSet<&Path> = files.iter().map(|file| file.path.as_path()).collect();
        self.unread
            .retain(|path, _| listed.contains(path.as_path()));
        self.unread.append(&mut unlisted);

        files.retain(|file| self.done.get(&file.path) != Some(&file.stamp));
        // The first to store a record keeps it, so a session goes before a fork
        // that copies it. A fork starts later, or if it copies the first record
        // too, its file is created later. The modification time says nothing:
        // the original may go on after the fork.
        files.sort_by_cached_key(|file| {
            let start = first_record_time(&file.path).unwrap_or(u64::MAX);
            (start, file.created, file.path.clone())
        });
        for file in files {
            let session = session_id(&file.path);
            let loads = match file.harness {
                Harness::Claude => claude_file_loads(&file.path, dirs, session),
                Harness::Codex => codex_file_loads(&file.path, dirs, session),
            };
            let found = match loads {
                Ok(found) => found,
                Err(e) => {
                    not_read(&mut self.unread, file.path, e.to_string());
                    continue;
                }
            };
            if found.long_lines > 0 {
                let reason = format!(
                    "{} line(s) over {} MiB were skipped",
                    found.long_lines,
                    MAX_LINE_BYTES / (1024 * 1024)
                );
                not_read(&mut self.unread, file.path.clone(), reason);
            } else {
                self.unread.remove(&file.path);
            }
            if let Some(at) = found.first_record {
                self.history_starts
                    .entry(file.harness)
                    .and_modify(|start| *start = at.min(*start))
                    .or_insert(at);
            }
            let finished =
                found.unconfirmed.is_empty() && found.long_lines == 0 && !found.unnamed_copy;
            self.unconfirmed
                .insert(file.path.clone(), found.unconfirmed);
            if !found.loads.is_empty() {
                store(&found.loads)?;
            }
            if finished {
                self.newly_read
                    .push((file.path.clone(), file.stamp.clone()));
            }
            self.done.insert(file.path, file.stamp);
        }
        Ok(())
    }
}

fn not_read(unread: &mut BTreeMap<PathBuf, String>, path: PathBuf, reason: String) {
    warn!(path = %path.display(), reason, "Session file not read in full");
    unread.insert(path, reason);
}

struct Transcript {
    path: PathBuf,
    modified: SystemTime,
    /// The modification time where the filesystem does not know it.
    created: SystemTime,
    /// Changes when the file does, and when [`READER_VERSION`] does.
    stamp: String,
    harness: Harness,
}

/// The newest `MAX_SESSION_FILES` transcripts under `root`. What cannot be
/// listed goes into `unread`.
fn transcripts(
    root: &Path,
    harness: Harness,
    unread: &mut BTreeMap<PathBuf, String>,
) -> Vec<Transcript> {
    if matches!(root.try_exists(), Ok(false)) {
        return Vec::new();
    }
    let mut files = Vec::new();
    for entry in walkdir::WalkDir::new(root) {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                let path = e.path().unwrap_or(root).to_path_buf();
                not_read(unread, path, e.to_string());
                continue;
            }
        };
        let is_log = entry.path().extension().is_some_and(|ext| ext == "jsonl");
        if !is_log || entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            not_read(unread, entry.into_path(), "not a regular file".to_string());
            continue;
        }
        let stat = entry
            .metadata()
            .map_err(std::io::Error::from)
            .and_then(|meta| Ok((meta.modified()?, meta)));
        match stat {
            Ok((modified, meta)) => {
                let since_1970 = modified
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default();
                files.push(Transcript {
                    stamp: format!("{READER_VERSION}:{}:{}", since_1970.as_nanos(), meta.len()),
                    path: entry.into_path(),
                    modified,
                    created: meta.created().unwrap_or(modified),
                    harness,
                });
            }
            Err(e) => not_read(unread, entry.into_path(), e.to_string()),
        }
    }
    files.sort_by_key(|file| std::cmp::Reverse(file.modified));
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
