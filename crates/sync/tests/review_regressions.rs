//! Data-loss and leak regressions found in review.

use skrills_sync::adapters::traits::AgentAdapter;
use skrills_sync::common::McpTransport;
use skrills_sync::{
    validate_skill_for_sync, ClaudeAdapter, CodexAdapter, Command, CopilotAdapter, CursorAdapter,
    Decision, ItemChange, McpServer, SkipReason, SyncOrchestrator, SyncParams, SyncReport,
    SyncValidationOptions, WriteReport,
};
use skrills_validate::ValidationTarget;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::tempdir;

fn put(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// Runs an interactive sync of everything that rejects the items named `no`.
fn sync_rejecting<S: AgentAdapter, T: AgentAdapter>(
    source: S,
    target: T,
    no: &'static str,
) -> SyncReport {
    let decider = move |change: &ItemChange| {
        Ok(if change.name == no {
            Decision::Reject
        } else {
            Decision::Accept
        })
    };
    let report = SyncOrchestrator::new(source, target)
        .with_kill_switch_marker(None)
        .with_decider(Arc::new(decider))
        .sync(&SyncParams {
            interactive: true,
            ..SyncParams::default()
        })
        .unwrap();
    assert!(report.success, "{report:?}");
    report
}

/// A rejected item is reported as declined and is not counted as written.
fn assert_only_declined(phase: &WriteReport, name: &str) {
    assert_eq!(phase.written, 0, "{phase:?}");
    let declined = |s: &&SkipReason| matches!(s, SkipReason::Declined { item } if item == name);
    assert_eq!(
        phase.skipped.iter().filter(declined).count(),
        1,
        "{phase:?}"
    );
}

#[test]
fn rejecting_a_copilot_agent_leaves_its_file_as_it_was() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("claude"), tmp.path().join("copilot"));
    put(
        &from.join("agents/rev.md"),
        "---\nname: rev\ndescription: src\n---\nSOURCE\n",
    );
    let mine = "---\nname: rev\ndescription: mine\nmodel: gpt-5\ncolor: blue\n---\nMINE\n";
    put(&to.join("agents/rev.agent.md"), mine);

    let report = sync_rejecting(
        ClaudeAdapter::with_root(from),
        CopilotAdapter::with_root(to.clone()),
        "rev",
    );
    assert_only_declined(&report.agents, "rev");

    assert_eq!(read(&to.join("agents/rev.agent.md")), mine);
}

#[test]
fn rejecting_a_copilot_instruction_leaves_its_file_as_it_was() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("cursor"), tmp.path().join("copilot"));
    put(
        &from.join("rules/style.mdc"),
        "---\nglobs: \"*.py\"\n---\nSOURCE\n",
    );
    let mine = "---\nglobs: \"*.rs\"\n---\nMINE\n";
    put(&to.join("instructions/style.instructions.md"), mine);

    let report = sync_rejecting(
        CursorAdapter::with_root(from),
        CopilotAdapter::with_root(to.clone()),
        "style",
    );
    assert_only_declined(&report.instructions, "style");

    assert_eq!(read(&to.join("instructions/style.instructions.md")), mine);
}

#[test]
fn rejecting_a_nested_claude_command_does_not_copy_it_to_the_top_level() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("copilot"), tmp.path().join("claude"));
    put(&from.join("prompts/commit.prompt.md"), "SOURCE\n");
    put(&to.join("commands/git/commit.md"), "MINE\n");

    let report = sync_rejecting(
        CopilotAdapter::with_root(from),
        ClaudeAdapter::with_root(to.clone()),
        "commit",
    );
    assert_only_declined(&report.commands, "commit");

    assert_eq!(read(&to.join("commands/git/commit.md")), "MINE\n");
    assert!(!to.join("commands/commit.md").exists());
}

#[test]
fn rejecting_an_mcp_server_leaves_its_entry_as_it_was() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("source"), tmp.path().join("target"));
    put(
        &from.join(".claude.json"),
        r#"{"mcpServers":{"kept":{"command":"new"},"added":{"command":"b"}}}"#,
    );
    // `type` and a non-string `env` value are both lost by a rewrite.
    let mine = serde_json::json!({"type": "stdio", "command": "old", "env": {"PORT": 8080}});
    put(
        &to.join(".claude.json"),
        &serde_json::json!({"mcpServers": {"kept": mine}}).to_string(),
    );

    let report = sync_rejecting(
        ClaudeAdapter::with_root(from),
        ClaudeAdapter::with_root(to.clone()),
        "kept",
    );
    // `added` is the one write.
    assert_eq!(report.mcp_servers.written, 1, "{report:?}");

    let written: serde_json::Value = serde_json::from_str(&read(&to.join(".claude.json"))).unwrap();
    assert_eq!(written["mcpServers"]["kept"], mine);
    assert_eq!(written["mcpServers"]["added"]["command"], "b");
}

/// A Claude home whose plugin `plug` ships the skill `foo`.
fn claude_with_plugin_skill(root: &Path) {
    let plugin = root.join("plugins/cache/pub/plug/1.0.0");
    put(
        &plugin.join(".claude-plugin/plugin.json"),
        r#"{"name":"plug","version":"1.0.0"}"#,
    );
    put(
        &plugin.join("skills/foo/SKILL.md"),
        "---\nname: foo\ndescription: plugin\n---\nPLUGIN\n",
    );
}

fn mirror_to_cursor(from: &Path, to: &Path) -> SyncReport {
    sync_mirror(from, to, false)
}

fn sync_mirror(from: &Path, to: &Path, dry_run: bool) -> SyncReport {
    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(from.to_path_buf()),
        CursorAdapter::with_root(to.to_path_buf()),
    )
    .with_kill_switch_marker(None)
    .sync(&SyncParams {
        full_plugin_mirror: true,
        dry_run,
        ..SyncParams::default()
    })
    .unwrap();
    assert!(report.success, "{report:?}");
    report
}

fn promises_flat_removal(report: &SyncReport) -> bool {
    let removal = |w: &String| w.contains("Would remove") && w.contains("foo");
    report.skills.warnings.iter().any(removal)
}

#[test]
fn a_dry_run_keeps_the_flat_copy_of_a_plugin_whose_mirror_is_refused() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("claude"), tmp.path().join("cursor"));
    claude_with_plugin_skill(&from);
    put(&to.join("skills/foo/SKILL.md"), "OLD COPY\n");
    put(&to.join("skills/foo/.skrills-synced"), "");
    // An unmarked plugin directory holding the user's own file is refused.
    put(&to.join("plugins/local/plug/user.txt"), "mine");

    let report = sync_mirror(&from, &to, true);

    assert!(!promises_flat_removal(&report), "{:?}", report.skills);
    assert_eq!(report.plugin_assets.written, 0, "{report:?}");
    let refusals = &report.plugin_assets.warnings;
    assert!(refusals.iter().any(|w| w.contains("plug")), "{refusals:?}");
}

#[test]
fn a_dry_run_names_the_flat_copy_the_first_mirror_replaces() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("claude"), tmp.path().join("cursor"));
    claude_with_plugin_skill(&from);
    put(&to.join("skills/foo/SKILL.md"), "OLD COPY\n");
    put(&to.join("skills/foo/.skrills-synced"), "");

    let report = sync_mirror(&from, &to, true);

    assert!(promises_flat_removal(&report), "{:?}", report.skills);
    assert!(to.join("skills/foo/SKILL.md").is_file());
    assert!(!to.join("plugins").exists(), "a dry run writes nothing");
}

#[test]
fn a_local_skill_sharing_a_plugin_skills_folder_survives_the_mirror() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("claude"), tmp.path().join("cursor"));
    claude_with_plugin_skill(&from);
    put(
        &from.join("skills/tools/foo/SKILL.md"),
        "---\nname: foo\ndescription: local\n---\nLOCAL\n",
    );

    assert!(mirror_to_cursor(&from, &to).success);

    assert!(read(&to.join("skills/foo/SKILL.md")).contains("LOCAL"));
}

#[test]
fn a_refused_mirror_keeps_the_flat_copy_of_a_plugin_skill() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("claude"), tmp.path().join("cursor"));
    claude_with_plugin_skill(&from);
    put(&to.join("skills/foo/SKILL.md"), "OLD COPY\n");
    put(&to.join("skills/foo/.skrills-synced"), "");
    // An unmarked plugin directory holding the user's own file is refused.
    put(&to.join("plugins/local/plug/user.txt"), "mine");

    assert!(mirror_to_cursor(&from, &to).success);

    assert!(!to.join("plugins/local/plug/skills").exists());
    assert_eq!(read(&to.join("skills/foo/SKILL.md")), "OLD COPY\n");
}

#[test]
fn a_mirrored_plugin_skill_loses_its_flat_copy_in_the_same_sync() {
    let tmp = tempdir().unwrap();
    let (from, to) = (tmp.path().join("claude"), tmp.path().join("cursor"));
    claude_with_plugin_skill(&from);
    put(&to.join("skills/foo/SKILL.md"), "OLD COPY\n");
    put(&to.join("skills/foo/.skrills-synced"), "");

    assert!(mirror_to_cursor(&from, &to).success);

    assert!(to.join("plugins/local/plug/skills/foo/SKILL.md").is_file());
    assert!(!to.join("skills/foo").exists());
}

fn stdio(name: &str, command: &str) -> McpServer {
    McpServer {
        name: name.to_string(),
        transport: McpTransport::Stdio,
        command: command.to_string(),
        args: Vec::new(),
        env: HashMap::new(),
        url: None,
        headers: None,
        enabled: true,
        allowed_tools: Vec::new(),
        disabled_tools: Vec::new(),
    }
}

/// The skills phase creates config.toml to set the feature flag, and the MCP
/// phase then keeps that file's mode while writing `env` secrets into it.
#[cfg(unix)]
#[test]
fn a_codex_config_created_by_the_skill_phase_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let mut server = stdio("secret", "srv");
    server.env.insert("TOKEN".into(), "sk-secret".into());
    let servers = HashMap::from([(server.name.clone(), server)]);
    let skill = Command::new(
        "foo".into(),
        b"---\nname: foo\ndescription: d\n---\nbody\n".to_vec(),
        PathBuf::from("/src/foo/SKILL.md"),
    );

    for skills_first in [true, false] {
        let tmp = tempdir().unwrap();
        let codex = CodexAdapter::with_root(tmp.path().to_path_buf());
        if skills_first {
            codex.write_skills(std::slice::from_ref(&skill)).unwrap();
        }
        codex.write_mcp_servers(&servers).unwrap();

        let config = tmp.path().join("config.toml");
        assert!(read(&config).contains("sk-secret"));
        let mode = fs::metadata(&config).unwrap().permissions().mode();
        assert_eq!(mode & 0o077, 0, "skills first: {skills_first}, {mode:o}");
    }
}

/// Codex expands no `${VAR}`, so writing one would hand the server the
/// placeholder itself.
#[test]
fn a_server_with_a_placeholder_is_skipped_for_codex_not_written_literally() {
    let tmp = tempdir().unwrap();
    let codex = CodexAdapter::with_root(tmp.path().to_path_buf());
    let mut env = stdio("env", "srv");
    env.env.insert("TOKEN".into(), "${TOKEN}".into());
    let mut args = stdio("args", "srv");
    args.args = vec!["--key".into(), "${KEY}".into()];
    let command = stdio("command", "${HOME}/bin/srv");
    let mut url = stdio("url", "");
    url.transport = McpTransport::Http;
    url.url = Some("https://${HOST}/mcp".into());
    let servers = [env, args, command, url, stdio("plain", "srv")]
        .into_iter()
        .map(|s| (s.name.clone(), s))
        .collect();

    let preview = codex
        .preview_mcp_servers(&servers, &codex.read_mcp_servers().unwrap())
        .unwrap();
    assert!(!tmp.path().join("config.toml").exists());
    let report = codex.write_mcp_servers(&servers).unwrap();
    assert_eq!(preview.written, report.written, "{preview:?}");
    assert_eq!(
        format!("{:?}", preview.skipped),
        format!("{:?}", report.skipped)
    );

    let config = read(&tmp.path().join("config.toml"));
    assert!(!config.contains("${"), "{config}");
    assert_eq!(report.written, 1, "{report:?}");
    let skipped = report
        .skipped
        .iter()
        .filter(|s| matches!(s, SkipReason::AgentSpecificFeature { .. }))
        .count();
    assert_eq!(skipped, 4, "{report:?}");
    for name in ["env", "args", "command", "url"] {
        assert!(names_server(&report, name), "{name}: {report:?}");
    }
    assert!(!names_server(&report, "plain"), "{report:?}");
}

/// The skipped count alone does not say which server Codex lacks, or why.
fn names_server(report: &WriteReport, name: &str) -> bool {
    let quoted = format!("`{name}`");
    report.action_needed.iter().any(|a| a.contains(&quoted))
}

#[test]
fn an_http_server_codex_cannot_hold_is_named_with_what_to_do() {
    let tmp = tempdir().unwrap();
    let codex = CodexAdapter::with_root(tmp.path().to_path_buf());
    let mut no_url = stdio("no-url", "");
    no_url.transport = McpTransport::Http;
    let mut header = stdio("header", "");
    header.transport = McpTransport::Http;
    header.url = Some("https://example.com/mcp".into());
    header.headers = Some(HashMap::from([(
        "X-Key".to_string(),
        "k-${KEY}".to_string(),
    )]));
    let servers = [no_url, header]
        .into_iter()
        .map(|s| (s.name.clone(), s))
        .collect();

    let report = codex.write_mcp_servers(&servers).unwrap();

    assert_eq!(report.written, 0, "{report:?}");
    assert!(names_server(&report, "no-url"), "{report:?}");
    assert!(names_server(&report, "header"), "{report:?}");
}

/// A shell expands `${HOME}` in its script itself, so Codex can run it.
#[test]
fn a_shell_script_server_reaches_codex_with_its_placeholders() {
    let shell = |name: &str, command: &str, args: &[&str]| {
        let mut server = stdio(name, command);
        server.args = args.iter().map(|a| a.to_string()).collect();
        server
    };
    let mut env = shell("env", "sh", &["-c", "exec srv"]);
    env.env.insert("TOKEN".into(), "${TOKEN}".into());
    let servers = [
        shell("plain", "sh", &["-c", "exec ${HOME}/bin/srv"]),
        shell("login", "/bin/bash", &["-lc", "exec ${HOME}/bin/srv"]),
        shell(
            "option",
            "bash",
            &["-o", "pipefail", "-c", "${HOME}/bin/srv"],
        ),
        // Nothing expands these: a script file's argument, a positional
        // parameter, another program's `-c`, and `env`.
        shell("file", "sh", &["run.sh", "${HOME}"]),
        shell(
            "positional",
            "sh",
            &["-c", "exec srv \"$1\"", "_", "${HOME}"],
        ),
        shell("fish", "fish", &["-c", "exec ${HOME}/bin/srv"]),
        shell("python", "python3", &["-c", "print('${HOME}')"]),
        env,
    ]
    .into_iter()
    .map(|s| (s.name.clone(), s))
    .collect();
    let tmp = tempdir().unwrap();
    let codex = CodexAdapter::with_root(tmp.path().to_path_buf());

    codex.write_mcp_servers(&servers).unwrap();

    let held = codex.read_mcp_servers().unwrap();
    let mut names: Vec<&str> = held.keys().map(String::as_str).collect();
    names.sort();
    assert_eq!(names, ["login", "option", "plain"]);
    assert_eq!(held["plain"].args[1], "exec ${HOME}/bin/srv");
}

/// A dry run must promise what the sync then does, through the boxed adapter
/// every command uses.
#[test]
fn a_dry_run_to_codex_skips_the_servers_the_sync_skips() {
    let tmp = tempdir().unwrap();
    let from = tmp.path().join("claude");
    put(
        &from.join(".claude.json"),
        r#"{"mcpServers":{"plain":{"command":"srv"},"secret":{"command":"srv","env":{"T":"${TOKEN}"}}}}"#,
    );
    let sync = |dry_run| {
        let target: Box<dyn AgentAdapter> =
            Box::new(CodexAdapter::with_root(tmp.path().join("codex")));
        SyncOrchestrator::new(ClaudeAdapter::with_root(from.clone()), target)
            .with_kill_switch_marker(None)
            .sync(&SyncParams {
                dry_run,
                sync_mcp_servers: true,
                ..SyncParams::none()
            })
            .unwrap()
            .mcp_servers
    };

    let (preview, real) = (sync(true), sync(false));

    assert_eq!(real.written, 1, "{real:?}");
    assert_eq!(real.skipped.len(), 1, "{real:?}");
    assert_eq!(preview.written, real.written, "{preview:?}");
    assert_eq!(
        format!("{:?}", preview.skipped),
        format!("{:?}", real.skipped)
    );
    assert_eq!(preview.action_needed, real.action_needed);
}

/// A skill found by discovery is keyed `dir/SKILL.md`, which is not a name.
#[test]
fn autofix_does_not_name_a_skill_after_its_key() {
    let skill = Command::new(
        "tools/review/SKILL.md".into(),
        b"# Review\n\nReviews code.\n".to_vec(),
        PathBuf::from("/src/tools/review/SKILL.md"),
    );

    let result = validate_skill_for_sync(
        &skill,
        ValidationTarget::Codex,
        &SyncValidationOptions { autofix: true },
    );

    let fixed = result
        .autofix
        .expect("a missing frontmatter is fixed")
        .content;
    assert!(fixed.contains("name: review\n"), "{fixed}");
}
