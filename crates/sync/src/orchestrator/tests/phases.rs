//! Phase failures and skips, instructions, and edge cases of what is enabled.

use super::*;

/// A failing phase used to discard the report of every phase that had
/// already written files, and `success` was always true.
#[test]
fn a_failing_phase_keeps_the_earlier_phases_and_marks_the_report_failed() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    fs::create_dir_all(src_dir.path().join("commands")).unwrap();
    fs::write(src_dir.path().join("commands/hello.md"), "# Hello").unwrap();
    fs::write(
        src_dir.path().join(".claude.json"),
        r#"{"mcpServers": {"s": {"command": "/bin/s"}}}"#,
    )
    .unwrap();
    // A malformed config.toml makes the MCP writer fail.
    fs::write(tgt_dir.path().join("config.toml"), "[unclosed\n").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target)
        .sync(&SyncParams {
            sync_commands: true,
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

    assert_eq!(report.commands.written, 1);
    assert!(!report.success);
    assert!(
        report
            .mcp_servers
            .warnings
            .iter()
            .any(|w| w.contains("failed")),
        "{:?}",
        report.mcp_servers.warnings
    );
}

/// SY-28: dry-run reported every item as written, so an in-sync pair
/// previewed `Skills: N synced` and then wrote nothing.
#[test]
fn a_dry_run_of_an_in_sync_pair_previews_no_writes() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("commands")).unwrap();
    fs::write(src_dir.path().join("commands/hello.md"), "# Hello").unwrap();
    fs::create_dir_all(src_dir.path().join("skills/alpha")).unwrap();
    fs::write(
        src_dir.path().join("skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: A\n---\n\nBody\n",
    )
    .unwrap();
    fs::write(src_dir.path().join("skills/alpha/notes.md"), "notes").unwrap();
    fs::write(
        src_dir.path().join("settings.json"),
        r#"{"model": "sonnet"}"#,
    )
    .unwrap();
    fs::write(
        src_dir.path().join(".claude.json"),
        r#"{"mcpServers": {"s": {"command": "/bin/s", "args": ["-x"]}}}"#,
    )
    .unwrap();

    let params = SyncParams {
        sync_commands: true,
        sync_skills: true,
        sync_mcp_servers: true,
        sync_preferences: true,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_plugin_assets: false,
        ..Default::default()
    };
    let orch = || {
        SyncOrchestrator::new(
            ClaudeAdapter::with_root(src_dir.path().to_path_buf()),
            CodexAdapter::with_root(tgt_dir.path().to_path_buf()),
        )
    };

    let first = orch()
        .sync(&SyncParams {
            dry_run: true,
            ..params.clone()
        })
        .unwrap();
    assert_eq!(first.commands.written, 1);
    assert_eq!(first.skills.written, 1);
    assert_eq!(first.mcp_servers.written, 1);
    // A Claude model has no Codex equivalent, so nothing to write there.
    assert_eq!(first.preferences.written, 0);

    assert!(orch().sync(&params).unwrap().success);

    let preview = orch()
        .sync(&SyncParams {
            dry_run: true,
            ..params.clone()
        })
        .unwrap();
    let real = orch().sync(&params).unwrap();
    for (what, p, r) in [
        ("commands", &preview.commands, &real.commands),
        ("skills", &preview.skills, &real.skills),
        ("mcp", &preview.mcp_servers, &real.mcp_servers),
        ("preferences", &preview.preferences, &real.preferences),
    ] {
        assert_eq!(p.written, 0, "{what} preview: {p:?}");
        assert_eq!(r.written, 0, "{what} real: {r:?}");
    }

    // A changed module is a write in the preview too.
    fs::write(src_dir.path().join("skills/alpha/notes.md"), "new notes").unwrap();
    let preview = orch()
        .sync(&SyncParams {
            dry_run: true,
            ..params
        })
        .unwrap();
    assert_eq!(preview.skills.written, 1);
}

/// Cursor loads Claude Code hooks from `~/.claude/settings.json` itself
/// (cursor.com/docs/reference/third-party-hooks) and runs every match from
/// both files, so a copy in `~/.cursor/hooks.json` ran each hook twice.
#[test]
fn claude_to_cursor_skips_hooks_cursor_loads_natively() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("hooks")).unwrap();
    fs::write(
        src_dir.path().join("hooks/PreToolUse.md"),
        r#"[{"command": "echo hi"}]"#,
    )
    .unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = crate::adapters::CursorAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target)
        .sync(&SyncParams {
            sync_commands: false,
            sync_mcp_servers: false,
            sync_preferences: false,
            sync_skills: false,
            sync_agents: false,
            sync_hooks: true,
            sync_instructions: false,
            sync_plugin_assets: false,
            ..Default::default()
        })
        .unwrap();

    assert_eq!(report.hooks.written, 0, "{:?}", report.hooks);
    assert!(
        matches!(
            report.hooks.skipped.as_slice(),
            [SkipReason::AgentSpecificFeature { feature, .. }] if feature.contains("settings.json")
        ),
        "{:?}",
        report.hooks.skipped
    );
    assert!(!tgt_dir.path().join("hooks.json").exists());
    assert!(report.success);
}

/// SY-37: Codex declares it cannot write hooks and its writer is a no-op,
/// yet the phase ran and reported success with no reason given.
#[test]
fn a_phase_the_target_cannot_write_is_skipped_with_a_reason() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("hooks")).unwrap();
    fs::write(src_dir.path().join("hooks/PreToolUse.md"), "echo hi").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target)
        .sync(&SyncParams {
            sync_commands: false,
            sync_mcp_servers: false,
            sync_preferences: false,
            sync_skills: false,
            sync_agents: false,
            sync_hooks: true,
            sync_instructions: false,
            sync_plugin_assets: false,
            ..Default::default()
        })
        .unwrap();

    assert_eq!(report.hooks.written, 0);
    assert!(
        matches!(
            report.hooks.skipped.as_slice(),
            [SkipReason::UnsupportedField { field, .. }] if field == "hooks"
        ),
        "{:?}",
        report.hooks.skipped
    );
    assert!(report.success);
}

/// The writer stores `my.cmd` as `mycmd.md`; skip-existing compared the
/// raw names, missed the match and overwrote the target's file.
#[test]
fn skip_existing_matches_names_the_way_the_writer_stores_them() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("commands")).unwrap();
    fs::write(src_dir.path().join("commands/my.cmd.md"), "# New").unwrap();
    fs::create_dir_all(tgt_dir.path().join("commands")).unwrap();
    fs::write(tgt_dir.path().join("commands/mycmd.md"), "# Existing").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = ClaudeAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target)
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

    assert_eq!(
        fs::read_to_string(tgt_dir.path().join("commands/mycmd.md")).unwrap(),
        "# Existing"
    );
    assert_eq!(report.commands.written, 0);
}

#[test]
fn skip_existing_instructions_does_not_overwrite() {
    use crate::adapters::CopilotAdapter;

    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Source (Claude) has a CLAUDE.md file - this becomes an instruction
    let src_claude_md = src_dir.path().join("CLAUDE.md");
    fs::write(&src_claude_md, "# New Instructions").unwrap();

    // Target (Copilot) already has instructions
    let tgt_instr_dir = tgt_dir.path().join("instructions");
    fs::create_dir_all(&tgt_instr_dir).unwrap();
    fs::write(
        tgt_instr_dir.join("CLAUDE.instructions.md"),
        "# Existing Instructions",
    )
    .unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CopilotAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_instructions: true,
        skip_existing_instructions: true,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.instructions.written, 0);
    assert_eq!(report.instructions.skipped.len(), 1);

    // Ensure target file was not overwritten
    let tgt_file = tgt_dir.path().join("instructions/CLAUDE.instructions.md");
    assert_eq!(
        fs::read_to_string(&tgt_file).unwrap(),
        "# Existing Instructions"
    );
}

#[test]
fn skip_existing_instructions_still_writes_new_items() {
    use crate::adapters::CopilotAdapter;

    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Source (Claude) has CLAUDE.md
    let src_claude_md = src_dir.path().join("CLAUDE.md");
    fs::write(&src_claude_md, "# New Instructions").unwrap();

    // Target (Copilot) has different instruction (not CLAUDE)
    let tgt_instr_dir = tgt_dir.path().join("instructions");
    fs::create_dir_all(&tgt_instr_dir).unwrap();
    fs::write(
        tgt_instr_dir.join("other.instructions.md"),
        "# Other Instructions",
    )
    .unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CopilotAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_instructions: true,
        skip_existing_instructions: true,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    // New instruction should be written
    assert_eq!(report.instructions.written, 1);
    assert_eq!(report.instructions.skipped.len(), 0);

    // New instruction should exist
    let new_file = tgt_dir.path().join("instructions/CLAUDE.instructions.md");
    assert!(new_file.exists());
}

#[test]
fn sync_with_empty_source_commands() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    // Source has no commands directory at all
    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_instructions: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.commands.written, 0);
    assert!(report.success);
}

#[test]
fn force_and_dry_run_combination() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    let src_cmd_dir = src_dir.path().join("commands");
    fs::create_dir_all(&src_cmd_dir).unwrap();
    fs::write(src_cmd_dir.join("cmd.md"), "# Command").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        force: true,
        dry_run: true,
        sync_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_instructions: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    // dry_run and force: should report written but not actually write
    assert_eq!(report.commands.written, 1);
    let tgt_file = tgt_dir.path().join("prompts/cmd.md");
    assert!(
        !tgt_file.exists(),
        "dry_run should not create files even with force"
    );
}

#[test]
fn skip_existing_with_all_items_already_existing() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    let src_cmd_dir = src_dir.path().join("commands");
    fs::create_dir_all(&src_cmd_dir).unwrap();
    fs::write(src_cmd_dir.join("a.md"), "# A new").unwrap();
    fs::write(src_cmd_dir.join("b.md"), "# B new").unwrap();

    let tgt_cmd_dir = tgt_dir.path().join("prompts");
    fs::create_dir_all(&tgt_cmd_dir).unwrap();
    fs::write(tgt_cmd_dir.join("a.md"), "# A existing").unwrap();
    fs::write(tgt_cmd_dir.join("b.md"), "# B existing").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_instructions: false,
        skip_existing_commands: true,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.commands.written, 0);
    assert_eq!(report.commands.skipped.len(), 2);
    // Existing content preserved
    assert_eq!(
        fs::read_to_string(tgt_cmd_dir.join("a.md")).unwrap(),
        "# A existing"
    );
    assert_eq!(
        fs::read_to_string(tgt_cmd_dir.join("b.md")).unwrap(),
        "# B existing"
    );
}

#[test]
fn sync_nothing_enabled() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_instructions: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert!(report.success);
    assert_eq!(report.commands.written, 0);
    assert_eq!(report.skills.written, 0);
}

#[test]
fn dry_run_skip_existing_reports_skipped() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();

    let src_cmd_dir = src_dir.path().join("commands");
    fs::create_dir_all(&src_cmd_dir).unwrap();
    fs::write(src_cmd_dir.join("existing.md"), "# New").unwrap();

    let tgt_cmd_dir = tgt_dir.path().join("prompts");
    fs::create_dir_all(&tgt_cmd_dir).unwrap();
    fs::write(tgt_cmd_dir.join("existing.md"), "# Old").unwrap();

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = CodexAdapter::with_root(tgt_dir.path().to_path_buf());

    let orchestrator = SyncOrchestrator::new(source, target);
    let params = SyncParams {
        dry_run: true,
        skip_existing_commands: true,
        sync_commands: true,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_instructions: false,
        ..Default::default()
    };

    let report = orchestrator.sync(&params).unwrap();
    assert_eq!(report.commands.written, 0);
    assert_eq!(report.commands.skipped.len(), 1);
}

/// A skill whose scripts directory cannot be read is copied without it, and
/// the report used to count it as a full copy.
#[cfg(unix)]
#[test]
fn a_skill_copied_without_a_directory_it_cannot_read_is_a_report_warning() {
    use std::os::unix::fs::PermissionsExt;
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    let skill = src_dir.path().join("skills/alpha");
    let scripts = skill.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(
        skill.join("SKILL.md"),
        "---\nname: alpha\ndescription: d\n---\nbody\n",
    )
    .unwrap();
    fs::write(scripts.join("run.sh"), "echo hi").unwrap();
    fs::set_permissions(&scripts, fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read_dir(&scripts).is_ok() {
        return; // root reads it anyway
    }

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(src_dir.path().to_path_buf()),
        CodexAdapter::with_root(tgt_dir.path().to_path_buf()),
    )
    .sync(&SyncParams {
        sync_skills: true,
        ..SyncParams::none()
    });
    fs::set_permissions(&scripts, fs::Permissions::from_mode(0o755)).unwrap();

    let skills = report.unwrap().skills;
    assert_eq!(skills.written, 1);
    assert_eq!(skills.warnings.len(), 1, "{skills:?}");
    assert!(skills.warnings[0].contains("alpha"), "{skills:?}");
    assert!(skills.warnings[0].contains("scripts"), "{skills:?}");
}
