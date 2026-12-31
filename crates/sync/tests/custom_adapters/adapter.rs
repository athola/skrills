//! Reading and writing skills, commands, agents, MCP servers and instructions in a custom layout.

use super::*;

#[test]
fn skills_with_modules_commands_and_agents_round_trip_through_the_custom_layout() {
    let home = tempfile::tempdir().unwrap();
    let adapter = ConfigAdapter::new(parse(WINDSURF, home.path()).unwrap());
    let root = home.path().join(".windsurf");
    let skill_source = tempfile::tempdir().unwrap();
    let source = skrills_sync::ClaudeAdapter::with_root(skill_source.path().to_path_buf());
    put(
        &skill_source.path().join("skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: A\n---\nBody\n",
    );
    put(
        &skill_source.path().join("skills/alpha/notes.md"),
        "notes\n",
    );
    put(&skill_source.path().join("commands/hello.md"), "# Hello\n");
    put(
        &skill_source.path().join("agents/rev.md"),
        "---\nname: rev\n---\nBody\n",
    );

    let skills = source.read_skills().unwrap();
    let skill_report = adapter.write_skills(&skills).unwrap();
    let command_report = adapter
        .write_commands(&source.read_commands(false).unwrap())
        .unwrap();
    let agent_report = adapter
        .write_agents(&source.read_agents().unwrap())
        .unwrap();

    assert_eq!(skill_report.written, 1);
    assert_eq!(command_report.written, 1);
    assert_eq!(agent_report.written, 1);
    assert!(root.join("skills/alpha/SKILL.md").is_file());
    assert!(root.join("skills/alpha/notes.md").is_file());
    assert_eq!(
        fs::read_to_string(root.join("workflows/hello.md")).unwrap(),
        "# Hello\n"
    );
    assert!(root.join("agents/rev.md").is_file());

    let back = adapter.read_skills().unwrap();
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].name, "alpha");
    assert_eq!(back[0].modules.len(), 1);
    assert_eq!(adapter.read_commands(false).unwrap()[0].name, "hello");
    assert_eq!(adapter.read_agents().unwrap()[0].name, "rev");
}

#[test]
fn readers_of_unconfigured_or_absent_directories_return_nothing() {
    let home = tempfile::tempdir().unwrap();
    let bare = ConfigAdapter::new(
        parse("name = \"x\"\nroot = \"/tmp/never-made\"\n", home.path()).unwrap(),
    );
    let absent = ConfigAdapter::new(parse(WINDSURF, home.path()).unwrap());

    for adapter in [&bare, &absent] {
        assert!(adapter.read_skills().unwrap().is_empty());
        assert!(adapter.read_commands(false).unwrap().is_empty());
        assert!(adapter.read_agents().unwrap().is_empty());
        assert!(adapter.read_instructions().unwrap().is_empty());
        assert!(adapter.read_mcp_servers().unwrap().is_empty());
        assert!(adapter.read_hooks().unwrap().is_empty());
    }
}

#[test]
fn mcp_servers_merge_into_the_configured_key_and_keep_other_keys() {
    let home = tempfile::tempdir().unwrap();
    let config = "name = \"x\"\nroot = \"~/.x\"\n[mcp]\npath = \"cfg/servers.json\"\nservers_key = \"servers\"\n";
    let adapter = ConfigAdapter::new(parse(config, home.path()).unwrap());
    let path = home.path().join(".x/cfg/servers.json");
    put(
        &path,
        r#"{"theme": "dark", "servers": {"mine": {"command": "/bin/mine"}}}"#,
    );
    let source = tempfile::tempdir().unwrap();
    put(
        &source.path().join(".claude.json"),
        r#"{"mcpServers": {"fresh": {"command": "/bin/fresh", "args": ["a"]}}}"#,
    );
    let servers = skrills_sync::ClaudeAdapter::with_root(source.path().to_path_buf())
        .read_mcp_servers()
        .unwrap();

    let report = adapter.write_mcp_servers(&servers).unwrap();

    assert_eq!(report.written, 1);
    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["theme"], "dark");
    assert_eq!(written["servers"]["mine"]["command"], "/bin/mine");
    assert_eq!(written["servers"]["fresh"]["command"], "/bin/fresh");
    assert!(
        written.get("mcpServers").is_none(),
        "the default key must not be added"
    );
    let read_back = adapter.read_mcp_servers().unwrap();
    assert_eq!(read_back["fresh"].args, vec!["a".to_string()]);
    assert!(read_back.contains_key("mine"));
}

#[test]
fn an_mcp_file_whose_servers_key_is_not_an_object_is_an_error_naming_the_file() {
    let home = tempfile::tempdir().unwrap();
    let config =
        "name = \"x\"\nroot = \"~/.x\"\n[mcp]\npath = \"m.json\"\nservers_key = \"servers\"\n";
    let adapter = ConfigAdapter::new(parse(config, home.path()).unwrap());
    let path = home.path().join(".x/m.json");
    put(&path, r#"{"servers": ["a"]}"#);

    let err = adapter.read_mcp_servers().unwrap_err().to_string();

    assert!(err.contains("not an object"), "{err}");
    assert!(err.contains("m.json"), "{err}");
}

#[test]
fn malformed_sse_and_incomplete_mcp_entries_are_skipped_and_the_rest_kept() {
    let home = tempfile::tempdir().unwrap();
    let config =
        "name = \"x\"\nroot = \"~/.x\"\n[mcp]\npath = \"m.json\"\nservers_key = \"mcpServers\"\n";
    let adapter = ConfigAdapter::new(parse(config, home.path()).unwrap());
    put(
        &home.path().join(".x/m.json"),
        r#"{"mcpServers": {
            "good": {"command": "/bin/good", "disabled": true},
            "remote": {"url": "https://example.com/mcp", "headers": {"a": "b"}},
            "stream": {"type": "sse", "url": "https://example.com/sse"},
            "empty": {},
            "bad-env": {"command": "/bin/x", "env": {"PORT": 80}}
        }}"#,
    );

    let servers = adapter.read_mcp_servers().unwrap();

    let mut names: Vec<&str> = servers.keys().map(String::as_str).collect();
    names.sort();
    assert_eq!(names, vec!["good", "remote"]);
    assert!(!servers["good"].enabled);
    assert_eq!(
        servers["remote"].url.as_deref(),
        Some("https://example.com/mcp")
    );
}

/// The target entry read as absent, so the merge replaced its `command`,
/// `args` and `env` with the source's, and nothing said why.
#[test]
fn an_undecodable_target_mcp_entry_is_named_in_the_report_and_not_overwritten() {
    let home = tempfile::tempdir().unwrap();
    let config =
        "name = \"x\"\nroot = \"~/.x\"\n[mcp]\npath = \"m.json\"\nservers_key = \"mcpServers\"\n";
    let adapter = ConfigAdapter::new(parse(config, home.path()).unwrap());
    let path = home.path().join(".x/m.json");
    let mine = serde_json::json!({"command": "/bin/mine", "env": {"PORT": 80}});
    put(
        &path,
        &serde_json::json!({"mcpServers": {"api": mine}}).to_string(),
    );
    let source = tempfile::tempdir().unwrap();
    put(
        &source.path().join(".claude.json"),
        r#"{"mcpServers": {"api": {"command": "/bin/theirs"}, "fresh": {"command": "/bin/fresh"}}}"#,
    );
    let servers = skrills_sync::ClaudeAdapter::with_root(source.path().to_path_buf())
        .read_mcp_servers()
        .unwrap();

    let preview = adapter
        .preview_mcp_servers(&servers, &adapter.read_mcp_servers().unwrap())
        .unwrap();
    let report = adapter.write_mcp_servers(&servers).unwrap();
    assert_eq!(preview.written, report.written, "{preview:?}");
    assert_eq!(preview.warnings, report.warnings);

    let written: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["mcpServers"]["api"], mine);
    assert_eq!(written["mcpServers"]["fresh"]["command"], "/bin/fresh");
    assert_eq!(report.written, 1);
    let warning = report
        .warnings
        .iter()
        .find(|w| w.contains("`api`"))
        .unwrap_or_else(|| panic!("no warning names `api`: {:?}", report.warnings));
    assert!(warning.contains(&path.display().to_string()), "{warning}");
    assert!(
        warning.contains("`env` is not an object of strings"),
        "{warning}"
    );
}

/// Coverage for decoder branches the other MCP tests do not reach.
#[test]
fn enabled_false_is_read_as_disabled_and_non_list_args_are_skipped() {
    let home = tempfile::tempdir().unwrap();
    let config =
        "name = \"x\"\nroot = \"~/.x\"\n[mcp]\npath = \"m.json\"\nservers_key = \"mcpServers\"\n";
    let adapter = ConfigAdapter::new(parse(config, home.path()).unwrap());
    put(
        &home.path().join(".x/m.json"),
        r#"{"mcpServers": {
            "off": {"command": "/bin/off", "enabled": false},
            "bad-args": {"command": "/bin/x", "args": "--flag"}
        }}"#,
    );

    let servers = adapter.read_mcp_servers().unwrap();

    assert_eq!(servers.keys().collect::<Vec<_>>(), vec!["off"]);
    assert!(!servers["off"].enabled);
}

#[test]
fn an_empty_servers_key_is_a_missing_key() {
    let home = tempfile::tempdir().unwrap();

    let found = problems(
        "name = \"x\"\nroot = \"/tmp/x\"\n[mcp]\npath = \"m.json\"\nservers_key = \"\"\n",
        home.path(),
    );

    assert_eq!(found, vec![ConfigProblem::MissingKey("mcp.servers_key")]);
}

/// Coverage: a linked file could be any file on disk, and a hidden one is
/// tool state, so neither is read as an item.
#[cfg(unix)]
#[test]
fn a_custom_adapter_does_not_read_linked_or_hidden_items() {
    let home = tempfile::tempdir().unwrap();
    let adapter = ConfigAdapter::new(parse(WINDSURF, home.path()).unwrap());
    let root = home.path().join(".windsurf");
    let outside = home.path().join("outside");
    put(&outside.join("secret.md"), "secret\n");
    put(&outside.join("linked/SKILL.md"), "secret\n");
    put(&root.join("workflows/real.md"), "# Real\n");
    put(&root.join("workflows/.hidden.md"), "# Hidden\n");
    std::os::unix::fs::symlink(outside.join("secret.md"), root.join("workflows/link.md")).unwrap();
    put(&root.join("skills/real/SKILL.md"), "real\n");
    put(&root.join("skills/.hidden/SKILL.md"), "hidden\n");
    std::os::unix::fs::symlink(outside.join("linked"), root.join("skills/linked")).unwrap();
    fs::create_dir_all(root.join("skills/leak")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.md"), root.join("skills/leak/SKILL.md"))
        .unwrap();

    let commands: Vec<String> = adapter
        .read_commands(false)
        .unwrap()
        .into_iter()
        .map(|command| command.name)
        .collect();
    let skills: Vec<String> = adapter
        .read_skills()
        .unwrap()
        .into_iter()
        .map(|skill| skill.name)
        .collect();

    assert_eq!(commands, vec!["real"]);
    assert_eq!(skills, vec!["real"]);
}

#[test]
fn instructions_land_in_a_managed_block_and_are_not_read_back_as_the_users_own() {
    let home = tempfile::tempdir().unwrap();
    let adapter = ConfigAdapter::new(parse(WINDSURF, home.path()).unwrap());
    let path = home.path().join(".windsurf/rules.md");
    put(&path, "# My rules\n");
    let source = tempfile::tempdir().unwrap();
    put(&source.path().join("CLAUDE.md"), "# From Claude\n");
    let instructions = skrills_sync::ClaudeAdapter::with_root(source.path().to_path_buf())
        .read_instructions()
        .unwrap();

    let report = adapter.write_instructions(&instructions).unwrap();

    assert_eq!(report.written, 1);
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("# My rules\n"), "{text}");
    assert!(text.contains("# From Claude"), "{text}");
    let read_back = adapter.read_instructions().unwrap();
    assert_eq!(read_back.len(), 1);
    assert_eq!(
        String::from_utf8_lossy(&read_back[0].content),
        "# My rules\n"
    );
    // A second identical write changes nothing.
    assert_eq!(
        adapter.write_instructions(&instructions).unwrap().written,
        0
    );
}
