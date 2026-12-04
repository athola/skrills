//! Copies older releases or Cursor's own plugin import leave behind.

use super::*;

/// Syncs a Claude `skills/synced/org_user/docs` skill into a Cursor target
/// holding the folder v0.9.0 wrote for it, and says whether that folder
/// survived.
fn sync_over_legacy_folder(keep_versions: bool, dry_run: bool) -> (bool, SyncReport) {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    let nested = src_dir.path().join("skills/synced/org_user/docs");
    fs::create_dir_all(&nested).unwrap();
    fs::write(
        nested.join("SKILL.md"),
        "---\nname: docs\ndescription: D\n---\nBody\n",
    )
    .unwrap();
    let legacy = tgt_dir.path().join("skills/syncedorg-userdocs");
    fs::create_dir_all(&legacy).unwrap();
    fs::write(legacy.join("SKILL.md"), "Body\n").unwrap();

    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        keep_versions,
        dry_run,
        ..Default::default()
    };
    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = crate::adapters::CursorAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target).sync(&params).unwrap();
    assert!(dry_run || tgt_dir.path().join("skills/docs/SKILL.md").is_file());
    (legacy.exists(), report)
}

#[test]
fn skill_sync_replaces_the_folder_an_older_release_wrote_under_the_full_path() {
    let (exists, report) = sync_over_legacy_folder(false, false);
    assert!(!exists, "{:?}", report.skills.warnings);
}

#[test]
fn skill_sync_keeps_the_older_folder_with_keep_versions_and_names_it_in_a_dry_run() {
    assert!(sync_over_legacy_folder(true, false).0);
    let (exists, report) = sync_over_legacy_folder(false, true);
    assert!(exists, "a dry run removes nothing");
    assert!(
        report
            .skills
            .warnings
            .iter()
            .any(|w| w.contains("syncedorg-userdocs")),
        "{:?}",
        report.skills.warnings
    );
}

/// Agent sync into a Codex target holding the copy v0.8.2 left in
/// `skills/agent-review`; says whether that copy survived.
fn sync_over_legacy_agent(keep_versions: bool, dry_run: bool) -> (bool, SyncReport) {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("agents")).unwrap();
    fs::write(
        src_dir.path().join("agents/review.md"),
        "---\nname: review\ndescription: Reviews\n---\nBody\n",
    )
    .unwrap();
    let legacy = tgt_dir.path().join("skills/agent-review");
    fs::create_dir_all(&legacy).unwrap();
    fs::write(legacy.join("SKILL.md"), "---\nname: review\n---\nBody\n").unwrap();
    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_agents: true,
        keep_versions,
        dry_run,
        ..Default::default()
    };
    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = crate::adapters::CodexAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target).sync(&params).unwrap();
    (legacy.exists(), report)
}

#[test]
fn agent_sync_keeps_the_older_copy_with_keep_versions_and_names_it_in_a_dry_run() {
    assert!(sync_over_legacy_agent(true, false).0);
    let (exists, report) = sync_over_legacy_agent(false, true);
    assert!(exists, "a dry run removes nothing");
    assert!(
        report
            .agents
            .warnings
            .iter()
            .any(|w| w.contains("agent-review")),
        "{:?}",
        report.agents.warnings
    );
}

/// A Claude home with plugin `p@market` installed and enabled (so Cursor
/// loads it itself) and plugin `q@market` in the cache only. Each ships
/// one command; `p` also ships an agent.
fn claude_home_with_an_imported_plugin() -> tempfile::TempDir {
    let src = tempdir().unwrap();
    let cache = src.path().join("plugins/cache/market");
    for plugin in ["p", "q"] {
        let version = cache.join(plugin).join("1.0.0");
        fs::create_dir_all(version.join(".claude-plugin")).unwrap();
        fs::write(
            version.join(".claude-plugin/plugin.json"),
            format!("{{\"name\": \"{plugin}\"}}"),
        )
        .unwrap();
        fs::create_dir_all(version.join("commands")).unwrap();
        fs::write(
            version.join(format!("commands/{plugin}-cmd.md")),
            "---\ndescription: D\n---\n# Cmd\n",
        )
        .unwrap();
    }
    fs::create_dir_all(cache.join("p/1.0.0/agents")).unwrap();
    fs::write(
        cache.join("p/1.0.0/agents/p-agent.md"),
        "---\nname: p-agent\ndescription: A\n---\nBody\n",
    )
    .unwrap();
    fs::write(
        src.path().join("plugins/installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": {"p@market": [
            {"scope": "user", "installPath": cache.join("p/1.0.0")}
        ]}})
        .to_string(),
    )
    .unwrap();
    fs::write(
        src.path().join("settings.json"),
        r#"{"enabledPlugins": {"p@market": true}}"#,
    )
    .unwrap();
    src
}

fn sync_commands_and_agents(
    src: &std::path::Path,
    target: impl AgentAdapter,
    keep_versions: bool,
    dry_run: bool,
) -> SyncReport {
    SyncOrchestrator::new(ClaudeAdapter::with_root(src.to_path_buf()), target)
        .sync(&SyncParams {
            sync_commands: true,
            sync_agents: true,
            sync_mcp_servers: false,
            sync_preferences: false,
            sync_skills: false,
            sync_hooks: false,
            sync_instructions: false,
            sync_plugin_assets: false,
            keep_versions,
            dry_run,
            ..Default::default()
        })
        .unwrap()
}

/// Cursor loads `p` from Claude Code, so its command and agent were listed
/// twice: once from the plugin, once from sync's flat copy.
#[test]
fn cursor_sync_leaves_a_natively_loaded_plugin_to_cursor_and_drops_its_old_copies() {
    let src = claude_home_with_an_imported_plugin();
    let tgt = tempdir().unwrap();
    let cursor = || crate::adapters::CursorAdapter::with_root(tgt.path().to_path_buf());
    let _ = sync_commands_and_agents(src.path(), cursor(), false, false);
    assert!(tgt.path().join("commands/p-cmd.md").exists());

    let importing = cursor().with_claude_dir(src.path().to_path_buf());
    let report = sync_commands_and_agents(src.path(), importing, false, false);

    assert!(!tgt.path().join("commands/p-cmd.md").exists(), "{report:?}");
    assert!(!tgt.path().join("agents/p-agent.md").exists(), "{report:?}");
    assert!(tgt.path().join("commands/q-cmd.md").exists());
}

/// The CLI hands the orchestrator a `Box<dyn AgentAdapter>`. The box has to
/// pass the native-import calls through to Cursor's adapter; its default
/// methods would copy the plugin's command and agent again.
#[test]
fn a_boxed_cursor_target_still_leaves_natively_loaded_plugins_to_cursor() {
    let src = claude_home_with_an_imported_plugin();
    let tgt = tempdir().unwrap();
    let cursor = || crate::adapters::CursorAdapter::with_root(tgt.path().to_path_buf());
    let _ = sync_commands_and_agents(src.path(), cursor(), false, false);

    let boxed: Box<dyn AgentAdapter> = Box::new(cursor().with_claude_dir(src.path().to_path_buf()));
    let report = sync_commands_and_agents(src.path(), boxed, false, false);

    assert!(!tgt.path().join("commands/p-cmd.md").exists(), "{report:?}");
    assert!(!tgt.path().join("agents/p-agent.md").exists(), "{report:?}");
    assert!(tgt.path().join("commands/q-cmd.md").exists());
}

#[test]
fn cursor_sync_keeps_old_copies_with_keep_versions_and_names_them_in_a_dry_run() {
    let src = claude_home_with_an_imported_plugin();
    let tgt = tempdir().unwrap();
    let cursor = || crate::adapters::CursorAdapter::with_root(tgt.path().to_path_buf());
    let _ = sync_commands_and_agents(src.path(), cursor(), false, false);
    let importing = || cursor().with_claude_dir(src.path().to_path_buf());

    let _ = sync_commands_and_agents(src.path(), importing(), true, false);
    assert!(tgt.path().join("commands/p-cmd.md").exists());

    let report = sync_commands_and_agents(src.path(), importing(), false, true);
    assert!(tgt.path().join("commands/p-cmd.md").exists());
    assert!(
        report
            .commands
            .warnings
            .iter()
            .any(|w| w.contains("Would remove") && w.contains("p-cmd")),
        "{:?}",
        report.commands.warnings
    );
}

#[test]
fn agent_sync_to_codex_removes_the_copy_v082_left_in_the_codex_skills_dir() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("agents")).unwrap();
    fs::write(
        src_dir.path().join("agents/review.md"),
        "---\nname: review\ndescription: Reviews\n---\nBody\n",
    )
    .unwrap();
    let legacy = tgt_dir.path().join("skills/agent-review");
    fs::create_dir_all(&legacy).unwrap();
    fs::write(legacy.join("SKILL.md"), "---\nname: review\n---\nBody\n").unwrap();

    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_agents: true,
        ..Default::default()
    };
    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = crate::adapters::CodexAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target).sync(&params).unwrap();

    assert!(tgt_dir
        .path()
        .join(".agents/skills/agent-review/SKILL.md")
        .is_file());
    assert!(!legacy.exists(), "{:?}", report.agents.warnings);
}

/// Without the full mirror there is no second copy to collide with, so
/// every skill goes through `write_skills` as before.
#[test]
fn sync_without_full_mirror_still_writes_plugin_skills() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    seed_claude_root_with_plugin_and_local_skill(src_dir.path());

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = crate::adapters::CursorAdapter::with_root(tgt_dir.path().to_path_buf());

    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_skills: true,
        sync_plugin_assets: false,
        full_plugin_mirror: false,
        ..Default::default()
    };

    let report = SyncOrchestrator::new(source, target).sync(&params).unwrap();

    assert_eq!(report.skills.written, 2, "both skills should be written");
    assert!(tgt_dir.path().join("skills/local-only/SKILL.md").exists());
    assert!(tgt_dir
        .path()
        .join("plugins/local/my-plugin/skills/deep-work/SKILL.md")
        .exists());
}

/// Codex declares `read_support().agents = false`, and the review asked
/// whether that left `CodexAdapter::write_agents` unreachable from `sync`.
/// It does not: only `plugin_assets` gates a sync, so the converted skill
/// really does land on disk.
#[test]
fn claude_to_codex_sync_agents_writes_converted_skill() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    let agents_dir = src_dir.path().join("agents");
    fs::create_dir_all(&agents_dir).unwrap();
    fs::write(
        agents_dir.join("reviewer.md"),
        "---\nname: reviewer\ndescription: Reviews code\n---\n# Reviewer\n",
    )
    .unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_plugin_assets: false,
        sync_agents: true,
        ..Default::default()
    };

    let report = SyncOrchestrator::new(source, target).sync(&params).unwrap();

    assert_eq!(report.agents.written, 1, "the agent should be written");
    assert!(
        tgt_dir
            .path()
            .join(".agents/skills/agent-reviewer/SKILL.md")
            .exists(),
        "write_agents should convert the agent into an agent-prefixed skill"
    );
}
