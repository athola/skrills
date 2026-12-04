//! Commands, MCP servers, models, skip-existing and dry runs.

use super::*;

#[test]
fn sync_commands_between_adapters() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Create source command
    let src_cmd_dir = src_dir.path().join("commands");
    fs::create_dir_all(&src_cmd_dir).unwrap();
    fs::write(src_cmd_dir.join("hello.md"), "# Hello").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.commands.written, 1);

    // Verify file was created
    let tgt_file = tgt_dir.path().join("prompts/hello.md");
    assert!(tgt_file.exists());
    assert_eq!(fs::read_to_string(&tgt_file).unwrap(), "# Hello");
}

/// Skip-existing compared against plugin-cache commands too, which the
/// Claude writer never overwrites, so a new command was skipped because a
/// plugin happened to ship one with the same name.
#[test]
fn skip_existing_ignores_plugin_commands_the_writer_would_not_touch() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("prompts")).unwrap();
    fs::write(src_dir.path().join("prompts/deploy.md"), "# Deploy").unwrap();
    let plugin_cmds = tgt_dir
        .path()
        .join("plugins/cache/market/plug/1.0.0/commands");
    fs::create_dir_all(&plugin_cmds).unwrap();
    fs::write(plugin_cmds.join("deploy.md"), "# Plugin deploy").unwrap();

    let report = SyncOrchestrator::new(
        CodexAdapter::with_root(src_dir.path().to_path_buf()),
        ClaudeAdapter::with_root(tgt_dir.path().to_path_buf()),
    )
    .sync(&SyncParams {
        sync_commands: true,
        skip_existing_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_plugin_assets: false,
        ..Default::default()
    })
    .unwrap();

    assert_eq!(report.commands.written, 1, "{:?}", report.commands);
    assert!(tgt_dir.path().join("commands/deploy.md").exists());
}

/// A target config that does not parse makes the real run refuse to
/// write; the dry run reported every server as "would write".
#[test]
fn dry_run_reports_an_unreadable_mcp_target_like_the_real_run() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::write(
        src_dir.path().join(".claude.json"),
        r#"{"mcpServers": {"s": {"command": "/bin/s"}}}"#,
    )
    .unwrap();
    fs::write(tgt_dir.path().join("config.toml"), "[unclosed\n").unwrap();

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(src_dir.path().to_path_buf()),
        CodexAdapter::with_root(tgt_dir.path().to_path_buf()),
    )
    .sync(&SyncParams {
        dry_run: true,
        sync_commands: false,
        sync_mcp_servers: true,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_plugin_assets: false,
        ..Default::default()
    })
    .unwrap();

    assert_eq!(report.mcp_servers.written, 0, "{:?}", report.mcp_servers);
    assert!(!report.success);
}

/// Two syncs into one target read, merge and write the same config files;
/// without a lock one of them loses its update. A second sync waits for
/// the lock on the target root.
#[test]
fn a_sync_waits_while_another_holds_the_target_lock() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("commands")).unwrap();
    fs::write(src_dir.path().join("commands/hello.md"), "# Hello").unwrap();
    let held = fs::File::create(tgt_dir.path().join(SYNC_LOCK_FILE)).unwrap();
    held.lock().unwrap();

    let (done, finished) = std::sync::mpsc::channel();
    let (src, tgt) = (src_dir.path().to_path_buf(), tgt_dir.path().to_path_buf());
    let worker = std::thread::spawn(move || {
        let report =
            SyncOrchestrator::new(ClaudeAdapter::with_root(src), CodexAdapter::with_root(tgt))
                .sync(&SyncParams {
                    sync_commands: true,
                    sync_mcp_servers: false,
                    sync_preferences: false,
                    sync_skills: false,
                    sync_agents: false,
                    sync_hooks: false,
                    sync_instructions: false,
                    sync_plugin_assets: false,
                    ..Default::default()
                })
                .map(|r| r.commands.written);
        done.send(report).unwrap();
    });

    assert!(
        finished
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_err(),
        "the sync ran while the lock was held"
    );
    held.unlock().unwrap();
    assert_eq!(finished.recv().unwrap().unwrap(), 1);
    worker.join().unwrap();
}

#[test]
fn skip_existing_commands_does_not_overwrite() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Source has a command with the same name as target
    let src_cmd_dir = src_dir.path().join("commands");
    fs::create_dir_all(&src_cmd_dir).unwrap();
    fs::write(src_cmd_dir.join("hello.md"), "# New Hello").unwrap();

    // Target already has the command
    let tgt_cmd_dir = tgt_dir.path().join("prompts");
    fs::create_dir_all(&tgt_cmd_dir).unwrap();
    fs::write(tgt_cmd_dir.join("hello.md"), "# Existing Hello").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        skip_existing_commands: true,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.commands.written, 0);
    assert_eq!(report.commands.skipped.len(), 1);

    // Ensure target file was not overwritten
    let tgt_file = tgt_dir.path().join("prompts/hello.md");
    assert_eq!(fs::read_to_string(&tgt_file).unwrap(), "# Existing Hello");
}

#[test]
fn skip_existing_commands_still_writes_new_items() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    let src_cmd_dir = src_dir.path().join("commands");
    fs::create_dir_all(&src_cmd_dir).unwrap();
    fs::write(src_cmd_dir.join("hello.md"), "# New Hello").unwrap();
    fs::write(src_cmd_dir.join("greet.md"), "# Greet").unwrap();

    let tgt_cmd_dir = tgt_dir.path().join("prompts");
    fs::create_dir_all(&tgt_cmd_dir).unwrap();
    fs::write(tgt_cmd_dir.join("hello.md"), "# Existing Hello").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        skip_existing_commands: true,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.commands.written, 1);
    assert_eq!(report.commands.skipped.len(), 1);

    // New command should be written, existing remains unchanged
    let hello_path = tgt_dir.path().join("prompts/hello.md");
    let greet_path = tgt_dir.path().join("prompts/greet.md");
    assert_eq!(fs::read_to_string(&hello_path).unwrap(), "# Existing Hello");
    assert_eq!(fs::read_to_string(&greet_path).unwrap(), "# Greet");
}

#[test]
fn dry_run_does_not_write() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    let src_cmd_dir = src_dir.path().join("commands");
    fs::create_dir_all(&src_cmd_dir).unwrap();
    fs::write(src_cmd_dir.join("hello.md"), "# Hello").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        dry_run: true,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.commands.written, 1);

    // Verify nothing was actually written
    let tgt_file = tgt_dir.path().join("prompts/hello.md");
    assert!(!tgt_file.exists());
}

#[test]
fn sync_mcp_servers() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Create source MCP config
    let settings_path = src_dir.path().join(".claude.json");
    fs::write(
        &settings_path,
        r#"{
            "mcpServers": {
                "test-server": {
                    "command": "/usr/bin/test"
                }
            }
        }"#,
    )
    .unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: true,
        sync_preferences: false,
        sync_skills: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.mcp_servers.written, 1);

    // Codex reads MCP servers from config.toml.
    let tgt_config = fs::read_to_string(tgt_dir.path().join("config.toml")).unwrap();
    assert!(
        tgt_config.contains("[mcp_servers.test-server]"),
        "{tgt_config}"
    );
}

#[test]
fn sync_keeps_the_codex_model_for_a_claude_model() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Create source settings with Claude model
    let settings_path = src_dir.path().join("settings.json");
    fs::write(&settings_path, r#"{"model": "sonnet"}"#).unwrap();
    fs::write(
        tgt_dir.path().join("config.toml"),
        "model = \"gpt-6.1-sol\"\n",
    )
    .unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: true,
        sync_skills: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.preferences.written, 0);

    // No current Claude -> Codex model table, so Codex keeps its model
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());
    assert_eq!(
        target.read_preferences().unwrap().model.as_deref(),
        Some("gpt-6.1-sol")
    );
    assert!(!tgt_dir.path().join("config.json").exists());
}

#[test]
fn sync_leaves_the_claude_model_unset_for_an_openai_model() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Create source config with OpenAI model
    let config_path = src_dir.path().join("config.json");
    fs::write(&config_path, r#"{"model": "gpt-4o"}"#).unwrap();

    let source = CodexAdapter::with_root(src_dir.path().to_path_buf());
    let target = ClaudeAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: true,
        sync_skills: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.preferences.written, 0);

    // No OpenAI -> Claude model table, so Claude's settings are untouched
    assert!(!tgt_dir.path().join("settings.json").exists());
}

/// A model id with no mapping was written verbatim into the other
/// vendor's config, where the tool rejects it. The target keeps its own.
#[test]
fn sync_leaves_target_model_alone_when_source_model_has_no_equivalent() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    fs::write(
        src_dir.path().join("settings.json"),
        r#"{"model": "custom-model-v1"}"#,
    )
    .unwrap();
    fs::write(tgt_dir.path().join("config.toml"), "model = \"gpt-5\"\n").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let report = SyncOrchestrator::new(source, target)
        .sync(&SyncParams {
            sync_commands: false,
            sync_mcp_servers: false,
            sync_preferences: true,
            sync_skills: false,
            ..Default::default()
        })
        .unwrap();

    assert_eq!(report.preferences.written, 0);
    assert!(
        report
            .preferences
            .warnings
            .iter()
            .any(|w| w.contains("custom-model-v1")),
        "{:?}",
        report.preferences.warnings
    );
    let content = fs::read_to_string(tgt_dir.path().join("config.toml")).unwrap();
    assert_eq!(content, "model = \"gpt-5\"\n");
}

/// Codex and Copilot share model ids, so an unmapped one still carries.
#[test]
fn sync_passes_an_unmapped_model_between_tools_of_one_vendor() {
    use crate::adapters::CopilotAdapter;

    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::write(src_dir.path().join("config.json"), r#"{"model": "gpt-5"}"#).unwrap();

    let source = CodexAdapter::with_root(src_dir.path().to_path_buf());
    let target = CopilotAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target)
        .sync(&SyncParams {
            sync_commands: false,
            sync_mcp_servers: false,
            sync_preferences: true,
            sync_skills: false,
            sync_agents: false,
            sync_hooks: false,
            sync_instructions: false,
            sync_plugin_assets: false,
            ..Default::default()
        })
        .unwrap();

    assert_eq!(report.preferences.written, 1);
}
