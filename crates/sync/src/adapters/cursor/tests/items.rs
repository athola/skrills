//! Commands, hooks, rules, paths and round trips through Cursor.

use super::*;

#[test]
fn adapter_basics() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().to_path_buf();
    let adapter = CursorAdapter::with_root(root.clone());
    crate::adapters::tests_common::assert_adapter_basics(&adapter, "cursor", &root, |fields| {
        assert!(fields.commands);
        assert!(fields.mcp_servers);
        assert!(!fields.preferences, "Cursor preferences are not yet mapped");
        assert!(fields.skills);
        assert!(fields.hooks);
        assert!(fields.agents);
        assert!(fields.instructions);
    });
}

#[test]
fn commands_round_trip() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let commands = vec![
        make_command("review-code", "# Review Code\n\nReview the code.\n"),
        make_command("deploy", "# Deploy\n\nDeploy to staging.\n"),
    ];

    let report = adapter.write_commands(&commands).unwrap();
    assert_eq!(report.written, 2);

    let read_back = adapter.read_commands(false).unwrap();
    assert_eq!(read_back.len(), 2);
    assert_eq!(read_back[0].name, "deploy");
    assert_eq!(read_back[1].name, "review-code");
}

#[test]
fn commands_empty_directory() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    crate::adapters::tests_common::assert_read_commands_empty(&adapter);
}

#[test]
fn hooks_event_name_translation() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let hook_entries = r#"[{"command": "./hooks/lint.sh", "type": "command", "timeout": 5}]"#;
    let hooks = vec![make_command("PreToolUse", hook_entries)];

    let report = adapter.write_hooks(&hooks).unwrap();
    assert_eq!(report.written, 1);

    // Verify the file uses camelCase
    let hooks_file = tmp.path().join("hooks.json");
    let content = std::fs::read_to_string(&hooks_file).unwrap();
    assert!(content.contains("preToolUse"), "Event should be camelCase");
    assert!(
        !content.contains("PreToolUse"),
        "Should not have PascalCase"
    );
}

#[test]
fn hooks_skip_unmappable_events() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let hooks = vec![make_command(
        "Notification",
        r#"[{"command": "./notify.sh"}]"#,
    )];

    let report = adapter.write_hooks(&hooks).unwrap();
    assert_eq!(report.written, 0);
    assert_eq!(report.skipped.len(), 1);
    assert!(matches!(
        &report.skipped[0],
        crate::report::SkipReason::AgentSpecificFeature { .. }
    ));
}

#[test]
fn rules_claude_md_becomes_always_apply() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let instructions = vec![make_command(
        "CLAUDE.md",
        "# Project Instructions\n\nDo things.\n",
    )];

    let report = adapter.write_instructions(&instructions).unwrap();
    assert_eq!(report.written, 1);

    let rule_path = tmp.path().join("rules/claude-md.mdc");
    assert!(rule_path.exists());
    let content = std::fs::read_to_string(&rule_path).unwrap();
    assert!(content.contains("alwaysApply: true"));
}

/// SY-44: the module docs said CLAUDE.md maps to `claude-md.mdc`; the Claude
/// reader names it `CLAUDE`, which the kebab sanitiser turns into `claude`.
#[test]
fn the_claude_instruction_is_written_to_claude_mdc() {
    let tmp = TempDir::new().unwrap();
    let source = crate::adapters::ClaudeAdapter::with_root(tmp.path().join("claude"));
    std::fs::create_dir_all(tmp.path().join("claude")).unwrap();
    std::fs::write(
        tmp.path().join("claude/CLAUDE.md"),
        "# Rules\n\nBe brief.\n",
    )
    .unwrap();
    let instructions = source.read_instructions().unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().join("cursor"));
    adapter.write_instructions(&instructions).unwrap();

    let rule = std::fs::read_to_string(tmp.path().join("cursor/rules/claude.mdc")).unwrap();
    assert!(rule.contains("alwaysApply: true"), "{rule}");
}

#[test]
fn rules_with_globs_preserved() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nglobs: \"**/*.test.ts\"\ndescription: Test guidelines\n---\n\n# Testing\n\nWrite good tests.\n";
    let instructions = vec![make_command("testing", content)];

    let report = adapter.write_instructions(&instructions).unwrap();
    assert_eq!(report.written, 1);

    let read_back = adapter.read_instructions().unwrap();
    assert_eq!(read_back.len(), 1);
    let content = String::from_utf8_lossy(&read_back[0].content);
    assert!(content.contains("globs:"));
    assert!(content.contains("alwaysApply: false"));
}

// S6: Verify alwaysApply: true is preserved in a round-trip through rules
#[test]
fn rules_always_apply_true_passthrough() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content =
        "---\nalwaysApply: true\ndescription: Important rule\n---\n\n# Always Active\n\nThis rule always applies.\n";
    let instructions = vec![make_command("always-on", content)];

    let report = adapter.write_instructions(&instructions).unwrap();
    assert_eq!(report.written, 1);

    let read_back = adapter.read_instructions().unwrap();
    assert_eq!(read_back.len(), 1);
    let read_content = String::from_utf8_lossy(&read_back[0].content);
    assert!(
        read_content.contains("alwaysApply: true"),
        "alwaysApply: true should be preserved in round-trip, got: {}",
        read_content
    );
}

// #183: Verify that rules in subdirectories produce unique names that don't
// collide with top-level rules whose name happens to match the flattened form.
#[test]
fn rules_subdirectory_name_collision() {
    let tmp = TempDir::new().unwrap();
    let rules_dir = tmp.path().join("rules");

    // Create a top-level rule: rules/foo-bar.mdc
    std::fs::create_dir_all(&rules_dir).unwrap();
    std::fs::write(
        rules_dir.join("foo-bar.mdc"),
        "---\nalwaysApply: false\ndescription: top-level rule\n---\n\n# Top-level foo-bar\n",
    )
    .unwrap();

    // Create a subdirectory rule: rules/foo/bar.mdc
    // After flattening, this becomes "foo-bar" which collides with the top-level rule.
    std::fs::create_dir_all(rules_dir.join("foo")).unwrap();
    std::fs::write(
        rules_dir.join("foo/bar.mdc"),
        "---\nalwaysApply: false\ndescription: subdirectory rule\n---\n\n# Subdirectory foo/bar\n",
    )
    .unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let rules = adapter.read_instructions().unwrap();

    // Both rules should be read (2 files on disk → 2 entries)
    assert_eq!(
        rules.len(),
        2,
        "Both top-level and subdirectory rules should be read"
    );

    // Verify the names, currently both flatten to "foo-bar" which is a known
    // limitation. The important thing is that neither file is silently dropped.
    let names: Vec<&str> = rules.iter().map(|r| r.name.as_str()).collect();
    assert!(
        names.contains(&"foo-bar"),
        "Should contain foo-bar, got: {:?}",
        names
    );

    // Both entries should have distinct content (even if names collide)
    let contents: Vec<String> = rules
        .iter()
        .map(|r| String::from_utf8_lossy(&r.content).to_string())
        .collect();
    let has_top_level = contents.iter().any(|c| c.contains("Top-level foo-bar"));
    let has_subdir = contents.iter().any(|c| c.contains("Subdirectory foo/bar"));
    assert!(has_top_level, "Top-level rule content should be present");
    assert!(has_subdir, "Subdirectory rule content should be present");
}

#[test]
fn commands_skip_unchanged_on_second_write() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let commands = vec![make_command("greet", "# Greet\n\nSay hello.\n")];

    let first = adapter.write_commands(&commands).unwrap();
    assert_eq!(first.written, 1);
    assert!(first.skipped.is_empty());

    let second = adapter.write_commands(&commands).unwrap();
    assert_eq!(second.written, 0, "unchanged command should be skipped");
    assert_eq!(second.skipped.len(), 1);
}

#[test]
fn commands_overwrite_when_content_changes() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let v1 = vec![make_command("greet", "# V1\n")];
    let first = adapter.write_commands(&v1).unwrap();
    assert_eq!(first.written, 1);

    let v2 = vec![make_command("greet", "# V2\n")];
    let second = adapter.write_commands(&v2).unwrap();
    assert_eq!(second.written, 1, "changed command should be written");
    assert!(second.skipped.is_empty());
}

#[test]
fn skills_skip_unchanged_on_second_write() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let skills = vec![make_skill_with_frontmatter("repeat-skill")];

    let first = adapter.write_skills(&skills).unwrap();
    assert_eq!(first.written, 1);

    let second = adapter.write_skills(&skills).unwrap();
    assert_eq!(second.written, 0, "unchanged skill should be skipped");
    assert_eq!(second.skipped.len(), 1);
}

#[test]
fn agents_skip_unchanged_on_second_write() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let agent_content = "---\nname: helper\nmodel: opus\n---\n\nHelp out.\n";
    let agents = vec![make_command("helper", agent_content)];

    let first = adapter.write_agents(&agents).unwrap();
    assert_eq!(first.written, 1);

    let second = adapter.write_agents(&agents).unwrap();
    assert_eq!(second.written, 0, "unchanged agent should be skipped");
    assert_eq!(second.skipped.len(), 1);
}

#[test]
fn rules_skip_unchanged_on_second_write() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let instructions = vec![make_command("CLAUDE.md", "# Instructions\n\nDo things.\n")];

    let first = adapter.write_instructions(&instructions).unwrap();
    assert_eq!(first.written, 1);

    let second = adapter.write_instructions(&instructions).unwrap();
    assert_eq!(second.written, 0, "unchanged rule should be skipped");
    assert_eq!(second.skipped.len(), 1);
}

#[test]
fn commands_hidden_files_skipped() {
    let tmp = TempDir::new().unwrap();
    let cmd_dir = tmp.path().join("commands");
    std::fs::create_dir_all(&cmd_dir).unwrap();

    std::fs::write(cmd_dir.join("visible.md"), "# Visible\n").unwrap();
    std::fs::write(cmd_dir.join(".hidden.md"), "# Hidden\n").unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let commands = adapter.read_commands(false).unwrap();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "visible");
}

#[test]
fn commands_non_md_files_skipped() {
    let tmp = TempDir::new().unwrap();
    let cmd_dir = tmp.path().join("commands");
    std::fs::create_dir_all(&cmd_dir).unwrap();

    std::fs::write(cmd_dir.join("real.md"), "# Real\n").unwrap();
    std::fs::write(cmd_dir.join("config.json"), "{}").unwrap();
    std::fs::write(cmd_dir.join("script.sh"), "#!/bin/bash\n").unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let commands = adapter.read_commands(false).unwrap();
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0].name, "real");
}

#[test]
fn commands_empty_list_writes_nothing() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let report = adapter.write_commands(&[]).unwrap();
    assert_eq!(report.written, 0);
    // commands dir should not be created for empty writes
    assert!(!tmp.path().join("commands").exists());
}

#[test]
fn commands_subdirectories_ignored() {
    let tmp = TempDir::new().unwrap();
    let cmd_dir = tmp.path().join("commands");
    std::fs::create_dir_all(cmd_dir.join("subdir")).unwrap();
    std::fs::write(cmd_dir.join("subdir/nested.md"), "# Nested\n").unwrap();
    std::fs::write(cmd_dir.join("top-level.md"), "# Top Level\n").unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let commands = adapter.read_commands(false).unwrap();
    assert_eq!(commands.len(), 1, "subdirectories should be skipped");
    assert_eq!(commands[0].name, "top-level");
}

#[test]
fn commands_frontmatter_stripped_on_write() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let content = "---\nallowed-tools: [Read, Write]\ndescription: Test command\n---\n\n# Do Thing\n\nCommand body.\n";
    let commands = vec![make_command("with-fm", content)];
    adapter.write_commands(&commands).unwrap();

    let read_back = as_written(adapter.read_commands(false).unwrap());
    let body = String::from_utf8_lossy(&read_back[0].content);
    assert!(
        !body.contains("---"),
        "Frontmatter should be stripped from commands"
    );
    assert!(body.contains("# Do Thing"), "Body should be preserved");
}

#[test]
fn paths_all_resolve_under_root() {
    let root = std::path::Path::new("/tmp/fake-cursor");
    assert_eq!(paths::skills_dir(root), root.join("skills"));
    assert_eq!(paths::commands_dir(root), root.join("commands"));
    assert_eq!(paths::agents_dir(root), root.join("agents"));
    assert_eq!(paths::rules_dir(root), root.join("rules"));
    assert_eq!(paths::hooks_path(root), root.join("hooks.json"));
    assert_eq!(paths::mcp_config_path(root), root.join("mcp.json"));
}

/// SY-25: a Claude skill written to Cursor loses its frontmatter there, so a
/// sync back out of Cursor (to Codex, say) used to produce a SKILL.md with no
/// `name:`/`description:`, which Codex does not load. The frontmatter now
/// rides along in a trailing comment and the Cursor reader puts it back.
#[test]
fn skill_frontmatter_survives_a_trip_through_cursor() {
    let tmp = TempDir::new().unwrap();
    let mut skill = make_skill_with_frontmatter("deep-work");
    skill.content = b"---\nname: deep-work\ndescription: A test skill\nmodel_hint: deep\ncategory: testing\n---\n\n# Deep Skill\n\nDo the thing.\n".to_vec();

    super::skills::write_skills(tmp.path(), std::slice::from_ref(&skill)).unwrap();
    let back = super::skills::read_skills(tmp.path()).unwrap();
    let back = String::from_utf8(back[0].content.clone()).unwrap();

    assert!(
        back.starts_with("---\nname: deep-work\ndescription: A test skill\nmodel_hint: deep\ncategory: testing\n---\n"),
        "frontmatter not restored:\n{back}"
    );
    assert!(back.contains("# Deep Skill\n\nDo the thing."), "{back}");
    assert!(!back.contains("skrills:frontmatter"), "{back}");
    assert!(!back.contains("model_hint: deep -->"), "{back}");
    assert_eq!(back.matches("A test skill").count(), 1, "{back}");

    // Writing the restored copy back to Cursor changes nothing.
    let restored = make_command("deep-work", &back);
    let again = super::skills::write_skills(tmp.path(), &[restored]).unwrap();
    assert_eq!(again.written, 0, "{again:?}");
}

/// A Cursor skill the user wrote by hand carries no stash and reads back as is.
#[test]
fn a_native_cursor_skill_reads_back_unchanged() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("skills/native");
    std::fs::create_dir_all(&dir).unwrap();
    let text = "# Native\n\nBody <!-- note -->\n";
    std::fs::write(dir.join("SKILL.md"), text).unwrap();

    let back = super::skills::read_skills(tmp.path()).unwrap();
    assert_eq!(back[0].content, text.as_bytes());
}

#[test]
fn command_frontmatter_survives_a_trip_through_cursor() {
    let tmp = TempDir::new().unwrap();
    let original = "---\ndescription: Review code\nallowed-tools: Read, Grep\n---\n\n# Review\n\nLook closely.\n";
    super::commands::write_commands(tmp.path(), &[make_command("review", original)]).unwrap();

    let on_disk = std::fs::read_to_string(tmp.path().join("commands/review.md")).unwrap();
    assert!(
        on_disk.starts_with("# Review"),
        "Cursor copy must not start with frontmatter:\n{on_disk}"
    );

    let back = super::commands::read_commands(tmp.path()).unwrap();
    let back = String::from_utf8(back[0].content.clone()).unwrap();
    assert_eq!(back, original);

    let again =
        super::commands::write_commands(tmp.path(), &[make_command("review", &back)]).unwrap();
    assert_eq!(again.written, 0);
}

/// `tools:` and `isolation:` have no Cursor field; they are kept aside so a
/// sync back restores the restriction, and dropping `isolation` is reported.
#[test]
fn agent_tool_restriction_survives_a_trip_through_cursor() {
    let tmp = TempDir::new().unwrap();
    let original = "---\nname: reader\ntools:\n  - Read\nisolation: worktree\nmodel: opus\n---\n\nRead only.\n";
    let report =
        super::agents::write_agents(tmp.path(), &[make_command("reader", original)]).unwrap();
    assert!(
        report.warnings.iter().any(|w| w.contains("isolation")),
        "{:?}",
        report.warnings
    );

    let back = super::agents::read_agents(tmp.path()).unwrap();
    let back = String::from_utf8(back[0].content.clone()).unwrap();
    assert!(back.contains("tools:\n  - Read\n"), "{back}");
    assert!(back.contains("isolation: worktree\n"), "{back}");
    assert!(back.contains("model: opus\n"), "{back}");
    assert!(back.trim_end().ends_with("Read only."), "{back}");
    assert!(!back.contains("skrills:frontmatter"), "{back}");

    let again = super::agents::write_agents(tmp.path(), &[make_command("reader", &back)]).unwrap();
    assert_eq!(again.written, 0, "{again:?}");
}

/// Invalid UTF-8 used to be decoded lossily, writing U+FFFD into the copy.
#[test]
fn invalid_utf8_is_skipped_not_mangled() {
    let tmp = TempDir::new().unwrap();
    let mut bad = make_command("bad", "x");
    bad.content = vec![b'#', b' ', 0xff, 0xfe, b'\n'];

    let skills = super::skills::write_skills(tmp.path(), std::slice::from_ref(&bad)).unwrap();
    let commands = super::commands::write_commands(tmp.path(), std::slice::from_ref(&bad)).unwrap();
    let agents = super::agents::write_agents(tmp.path(), std::slice::from_ref(&bad)).unwrap();

    for report in [&skills, &commands, &agents] {
        assert_eq!(report.written, 0);
        assert!(
            matches!(
                report.skipped.as_slice(),
                [crate::report::SkipReason::ParseError { .. }]
            ),
            "{:?}",
            report.skipped
        );
    }
}

/// A linked skill folder is read, but a `SKILL.md` that is itself a link could
/// be any file on disk, and it would be copied into every other tool.
#[cfg(unix)]
#[test]
fn a_linked_skill_md_is_not_read() {
    let outside = TempDir::new().unwrap();
    std::fs::write(outside.path().join("secret"), "key").unwrap();
    std::fs::create_dir(outside.path().join("mine")).unwrap();
    std::fs::write(outside.path().join("mine/SKILL.md"), "body").unwrap();
    let tmp = TempDir::new().unwrap();
    let skills = tmp.path().join("skills");
    std::fs::create_dir_all(skills.join("leak")).unwrap();
    let link = std::os::unix::fs::symlink::<std::path::PathBuf, std::path::PathBuf>;
    link(outside.path().join("secret"), skills.join("leak/SKILL.md")).unwrap();
    link(outside.path().join("mine"), skills.join("mine")).unwrap();

    let read = CursorAdapter::with_root(tmp.path().to_path_buf())
        .read_skills()
        .unwrap();

    let names: Vec<&str> = read.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["mine"]);
}
