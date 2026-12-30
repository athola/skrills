//! Unit tests for the setup module.
//!
//! These tests follow TDD/BDD principles, focusing on business logic and use cases.

use super::*;
use std::fs;
use tempfile::TempDir;

fn env_guard() -> std::sync::MutexGuard<'static, ()> {
    skrills_test_utils::env_guard()
}

/// Test fixture helper for creating temporary home directories
fn create_test_home() -> Result<TempDir> {
    TempDir::new().context("Failed to create temp dir")
}

/// Set HOME environment variable to test directory, returning an RAII guard
/// that restores the original value on drop.
/// Note: dirs::home_dir() may not respect this on all platforms
fn set_test_home(dir: &TempDir) -> skrills_test_utils::EnvVarGuard {
    skrills_test_utils::set_env_var("HOME", Some(dir.path().to_str().unwrap()))
}

/// The installer passes `--bin-dir ~/.skrills/bin` while running the binary
/// it just put there. When the two paths name the same file through a
/// symlink, copying would truncate the binary onto itself.
#[cfg(unix)]
#[test]
fn install_binary_leaves_the_running_binary_alone_behind_a_symlink() -> Result<()> {
    let _guard = env_guard();
    let home = create_test_home()?;
    let _home = set_test_home(&home);

    let real_dir = home.path().join("real-bin");
    fs::create_dir_all(&real_dir)?;
    let exe = installed_binary_path(&real_dir);
    fs::write(&exe, b"binary contents")?;
    let linked_dir = home.path().join("linked-bin");
    std::os::unix::fs::symlink(&real_dir, &linked_dir)?;

    let installed = install_binary(&linked_dir, &exe)?;

    assert_eq!(installed, installed_binary_path(&linked_dir));
    assert_eq!(fs::read(&exe)?, b"binary contents");
    Ok(())
}

#[cfg(test)]
mod client_tests {
    use super::*;

    #[test]
    fn test_client_base_dir_claude() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let base_dir = Client::Claude.base_dir()?;
        assert!(base_dir.ends_with(".claude"));
        Ok(())
    }

    #[test]
    fn test_client_base_dir_codex() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let base_dir = Client::Codex.base_dir()?;
        assert!(base_dir.ends_with(".codex"));
        Ok(())
    }

    #[test]
    fn test_client_default_bin_dir() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let bin_dir = Client::Claude.default_bin_dir()?;
        assert!(bin_dir.ends_with(".claude/bin"));
        Ok(())
    }

    /// Setup kept its own Copilot lookup, which on macOS picked
    /// `~/Library/Application Support/copilot` when `~/.copilot` was missing,
    /// a directory Copilot CLI never reads and sync no longer writes.
    #[test]
    fn copilot_base_dir_matches_the_sync_adapter() -> Result<()> {
        use skrills_sync::adapters::traits::AgentAdapter;
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        assert_eq!(
            Client::Copilot.base_dir()?,
            skrills_sync::CopilotAdapter::new()?.config_root()
        );
        Ok(())
    }

    #[test]
    fn test_client_base_dir_copilot() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // With no legacy .copilot dir, falls back to config dir or legacy path
        let base_dir = Client::Copilot.base_dir()?;
        // Should end with "copilot" regardless of XDG or legacy path
        assert!(
            base_dir.ends_with("copilot") || base_dir.ends_with(".copilot"),
            "Copilot base_dir should end with copilot: {:?}",
            base_dir
        );
        Ok(())
    }

    #[test]
    fn test_client_base_dir_copilot_legacy_takes_precedence() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create legacy .copilot directory
        fs::create_dir_all(temp.path().join(".copilot"))?;

        let base_dir = Client::Copilot.base_dir()?;
        assert!(
            base_dir.ends_with(".copilot"),
            "Legacy .copilot should take precedence: {:?}",
            base_dir
        );
        Ok(())
    }

    #[test]
    fn test_client_base_dir_cursor() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let base_dir = Client::Cursor.base_dir()?;
        assert!(base_dir.ends_with(".cursor"));
        Ok(())
    }

    #[test]
    fn test_client_as_str() {
        assert_eq!(Client::Claude.as_str(), "claude");
        assert_eq!(Client::Codex.as_str(), "codex");
        assert_eq!(Client::Copilot.as_str(), "copilot");
        assert_eq!(Client::Cursor.as_str(), "cursor");
    }

    #[test]
    fn test_client_from_str_valid() -> Result<()> {
        assert_eq!(Client::from_str("claude")?, Client::Claude);
        assert_eq!(Client::from_str("codex")?, Client::Codex);
        assert_eq!(Client::from_str("copilot")?, Client::Copilot);
        assert_eq!(Client::from_str("cursor")?, Client::Cursor);
        assert_eq!(Client::from_str("CLAUDE")?, Client::Claude);
        assert_eq!(Client::from_str("Codex")?, Client::Codex);
        assert_eq!(Client::from_str("COPILOT")?, Client::Copilot);
        assert_eq!(Client::from_str("Cursor")?, Client::Cursor);
        Ok(())
    }

    #[test]
    fn test_client_from_str_invalid() {
        assert!(Client::from_str("invalid").is_err());
        assert!(Client::from_str("").is_err());
        assert!(Client::from_str("vscode").is_err());
    }
}

#[cfg(test)]
mod detection_tests {
    use super::*;

    #[test]
    fn test_is_setup_detects_fresh_install() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Fresh install - no setup
        assert!(!is_setup(Client::Claude)?);
        assert!(!is_setup(Client::Codex)?);
        Ok(())
    }

    // Note: These tests verify the logic but may not work with dirs::home_dir()
    // which doesn't always respect HOME env var. They demonstrate the intended behavior.

    #[test]
    fn test_is_first_run_no_setup() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        assert!(is_first_run()?);
        Ok(())
    }

    // Note: These tests demonstrate expected behavior but may be skipped
    // due to HOME directory limitations in test environment
}

#[cfg(test)]
mod parse_tests {
    use super::*;

    #[test]
    fn test_parse_clients_claude() -> Result<()> {
        let clients = parse_clients("claude")?;
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0], Client::Claude);
        Ok(())
    }

    #[test]
    fn test_parse_clients_codex() -> Result<()> {
        let clients = parse_clients("codex")?;
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0], Client::Codex);
        Ok(())
    }

    #[test]
    fn test_parse_clients_both() -> Result<()> {
        let clients = parse_clients("both")?;
        assert_eq!(clients.len(), 2);
        assert_eq!(clients[0], Client::Claude);
        assert_eq!(clients[1], Client::Codex);
        Ok(())
    }

    #[test]
    fn test_parse_clients_copilot() -> Result<()> {
        let clients = parse_clients("copilot")?;
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0], Client::Copilot);
        Ok(())
    }

    #[test]
    fn test_parse_clients_cursor() -> Result<()> {
        let clients = parse_clients("cursor")?;
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0], Client::Cursor);
        Ok(())
    }

    #[test]
    fn test_parse_clients_all() -> Result<()> {
        let clients = parse_clients("all")?;
        assert_eq!(clients.len(), 4);
        assert!(clients.contains(&Client::Claude));
        assert!(clients.contains(&Client::Codex));
        assert!(clients.contains(&Client::Copilot));
        assert!(clients.contains(&Client::Cursor));
        Ok(())
    }

    #[test]
    fn test_parse_clients_case_insensitive() -> Result<()> {
        for (mixed, lower) in [
            ("CLAUDE", "claude"),
            ("Codex", "codex"),
            ("BOTH", "both"),
            ("ALL", "all"),
            ("Copilot", "copilot"),
            ("CURSOR", "cursor"),
        ] {
            assert_eq!(parse_clients(mixed)?, parse_clients(lower)?, "{mixed}");
        }
        Ok(())
    }

    #[test]
    fn test_parse_clients_invalid() {
        assert!(parse_clients("invalid").is_err());
        assert!(parse_clients("").is_err());
        assert!(parse_clients("vscode").is_err());
    }
}

#[cfg(test)]
mod bdd_scenarios {
    use super::*;

    // BDD: Given-When-Then style tests for business scenarios

    #[test]
    fn scenario_fresh_install_detects_no_setup() -> Result<()> {
        // Given: A fresh system with no existing skrills setup
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // When: I check if setup exists
        let is_first = is_first_run()?;

        // Then: The system should detect this is a first run
        assert!(is_first);
        Ok(())
    }

    // Note: Integration tests use actual HOME directory - see Makefile demos

    #[test]
    fn scenario_user_wants_both_clients() -> Result<()> {
        // Given: A user wants to set up both Claude and Codex
        let client_spec = "both";

        // When: I parse the client specification
        let clients = parse_clients(client_spec)?;

        // Then: I should get both clients
        assert_eq!(clients.len(), 2);
        assert!(clients.contains(&Client::Claude));
        assert!(clients.contains(&Client::Codex));
        Ok(())
    }
}

#[cfg(test)]
mod is_setup_detection_tests {
    use super::*;

    #[test]
    fn test_is_setup_claude_with_mcp_json() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .claude directory
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;

        // Create .mcp.json with skrills entry
        let mcp_path = claude_dir.join(".mcp.json");
        fs::write(
            &mcp_path,
            r#"{"mcpServers": {"skrills": {"command": "skrills"}}}"#,
        )?;

        // Should detect setup
        assert!(is_setup(Client::Claude)?);
        Ok(())
    }

    #[test]
    fn test_is_setup_claude_no_setup() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .claude directory but no setup files
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;

        // Should not detect setup
        assert!(!is_setup(Client::Claude)?);
        Ok(())
    }

    #[test]
    fn test_is_setup_codex_with_config_toml() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .codex directory
        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;

        // Create config.toml with skrills MCP server
        let config_path = codex_dir.join("config.toml");
        fs::write(&config_path, "[mcp_servers.skrills]\ncommand = \"skrills\"")?;

        // Should detect setup
        assert!(is_setup(Client::Codex)?);
        Ok(())
    }

    #[test]
    fn test_is_setup_codex_no_setup() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .codex directory but no setup files
        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;

        // Should not detect setup
        assert!(!is_setup(Client::Codex)?);
        Ok(())
    }

    #[test]
    fn test_is_setup_copilot_with_mcp_config_json() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .copilot directory (legacy path, so base_dir finds it)
        let copilot_dir = temp.path().join(".copilot");
        fs::create_dir_all(&copilot_dir)?;

        // Create mcp-config.json with skrills entry
        let mcp_path = copilot_dir.join("mcp-config.json");
        fs::write(
            &mcp_path,
            r#"{"mcpServers": {"skrills": {"command": "skrills"}}}"#,
        )?;

        assert!(is_setup(Client::Copilot)?);
        Ok(())
    }

    #[test]
    fn test_is_setup_copilot_no_setup() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .copilot directory but no setup files
        let copilot_dir = temp.path().join(".copilot");
        fs::create_dir_all(&copilot_dir)?;

        assert!(!is_setup(Client::Copilot)?);
        Ok(())
    }

    #[test]
    fn test_is_setup_cursor_with_mcp_json() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .cursor directory
        let cursor_dir = temp.path().join(".cursor");
        fs::create_dir_all(&cursor_dir)?;

        // Create mcp.json with skrills entry
        let mcp_path = cursor_dir.join("mcp.json");
        fs::write(
            &mcp_path,
            r#"{"mcpServers": {"skrills": {"command": "skrills"}}}"#,
        )?;

        assert!(is_setup(Client::Cursor)?);
        Ok(())
    }

    #[test]
    fn test_is_setup_cursor_no_setup() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Create .cursor directory but no setup files
        let cursor_dir = temp.path().join(".cursor");
        fs::create_dir_all(&cursor_dir)?;

        assert!(!is_setup(Client::Cursor)?);
        Ok(())
    }

    /// A config that does not parse may hold a registration, so it is
    /// neither a first run nor a client to offer.
    #[test]
    fn a_config_that_does_not_parse_is_not_reported_as_no_setup() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);
        let _copilot = skrills_test_utils::set_env_var("COPILOT_HOME", None);
        let _xdg = skrills_test_utils::set_env_var("XDG_CONFIG_HOME", None);
        let _codex = skrills_test_utils::set_env_var("CODEX_HOME", None);
        fs::create_dir_all(temp.path().join(".codex"))?;
        fs::write(temp.path().join(".codex/config.toml"), "[unclosed\n")?;

        let err = check_first_run().unwrap_err();
        assert!(err.to_string().contains("Codex"), "{err}");
        assert!(
            is_first_run()?,
            "callers of the older function see no change"
        );
        assert_eq!(
            clients_to_add(setup_state())?,
            ["Claude Code", "Copilot", "Cursor"]
        );

        let err = clients_to_add(SetupState {
            missing: Vec::new(),
            ..setup_state()
        })
        .unwrap_err();
        assert!(err.to_string().contains("Codex"), "{err}");

        // A client known to be set up settles the question.
        fs::write(
            temp.path().join(".claude.json"),
            r#"{"mcpServers": {"skrills": {"command": "skrills"}}}"#,
        )?;
        assert!(!check_first_run()?);
        assert!(!is_first_run()?);
        Ok(())
    }

    #[test]
    fn test_is_first_run_partial_setup() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        // Set up Claude only
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;
        let mcp_path = claude_dir.join(".mcp.json");
        fs::write(&mcp_path, r#"{"mcpServers": {"skrills": {}}}"#)?;

        // Should not be first run (Claude is set up)
        assert!(!is_first_run()?);
        Ok(())
    }
}

#[cfg(test)]
mod register_claude_mcp_tests {
    use super::*;
    use std::cell::RefCell;
    use std::fs;

    /// A `claude` CLI stand-in that records its arguments and answers with a
    /// fixed outcome, so no test touches the developer's real Claude config.
    struct FakeClaude {
        calls: RefCell<Vec<Vec<String>>>,
        succeed: Option<bool>,
    }

    impl FakeClaude {
        fn missing() -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                succeed: None,
            }
        }

        fn answering(success: bool) -> Self {
            Self {
                calls: RefCell::new(Vec::new()),
                succeed: Some(success),
            }
        }

        fn run(&self, args: &[&OsStr], _input: Option<&str>) -> std::io::Result<ClaudeCliOutcome> {
            self.calls.borrow_mut().push(
                args.iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect(),
            );
            match self.succeed {
                None => Err(std::io::Error::from(std::io::ErrorKind::NotFound)),
                Some(success) => Ok(ClaudeCliOutcome {
                    success,
                    stderr: if success {
                        String::new()
                    } else {
                        "boom".to_string()
                    },
                }),
            }
        }
    }

    #[test]
    fn test_register_claude_mcp_creates_new_file() -> Result<()> {
        let temp = create_test_home()?;
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;
        let fake = FakeClaude::missing();

        register_claude_mcp_with(
            &claude_dir,
            &temp.path().join("skrills"),
            false,
            &|a, input| fake.run(a, input),
        )?;

        let content = fs::read_to_string(claude_dir.join(".mcp.json"))?;
        let parsed: serde_json::Value = serde_json::from_str(&content)?;
        assert_eq!(parsed["mcpServers"]["skrills"]["args"][0], "serve");
        Ok(())
    }

    #[test]
    fn test_register_claude_mcp_updates_existing() -> Result<()> {
        let temp = create_test_home()?;
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;
        let mcp_path = claude_dir.join(".mcp.json");
        fs::write(
            &mcp_path,
            r#"{"mcpServers": {"other": {"command": "other"}}}"#,
        )?;
        let fake = FakeClaude::answering(false);

        register_claude_mcp_with(
            &claude_dir,
            &temp.path().join("skrills"),
            false,
            &|a, input| fake.run(a, input),
        )?;

        let parsed: serde_json::Value = serde_json::from_str(&fs::read_to_string(&mcp_path)?)?;
        assert!(parsed["mcpServers"]["skrills"].is_object());
        assert_eq!(parsed["mcpServers"]["other"]["command"], "other");
        Ok(())
    }

    /// The CLI's default scope is per-directory, which `is_setup` never sees.
    #[test]
    fn register_claude_mcp_uses_user_scope_and_skips_the_fallback() -> Result<()> {
        let temp = create_test_home()?;
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;
        let fake = FakeClaude::answering(true);

        register_claude_mcp_with(
            &claude_dir,
            Path::new("/opt/skrills"),
            false,
            &|a, input| fake.run(a, input),
        )?;

        let calls = fake.calls.borrow();
        assert_eq!(
            calls[0],
            [
                "mcp",
                "add",
                "--scope",
                "user",
                "--transport",
                "stdio",
                "skrills",
                "--",
                "/opt/skrills",
                "serve"
            ]
        );
        assert!(!claude_dir.join(".mcp.json").exists());
        Ok(())
    }

    #[test]
    fn is_setup_claude_reads_the_user_scope_registration() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        assert!(!is_setup(Client::Claude)?);
        fs::write(
            temp.path().join(".claude.json"),
            r#"{"mcpServers": {"skrills": {"command": "skrills"}}}"#,
        )?;
        assert!(is_setup(Client::Claude)?);
        Ok(())
    }

    #[test]
    fn uninstall_claude_removes_the_user_scope_registration() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);
        fs::write(
            temp.path().join(".claude.json"),
            r#"{"mcpServers": {"skrills": {"command": "skrills"}}}"#,
        )?;
        let fake = FakeClaude::answering(true);

        uninstall_claude_with(&|a, input| fake.run(a, input))?;

        assert_eq!(
            fake.calls.borrow()[0],
            ["mcp", "remove", "--scope", "user", "skrills"]
        );
        Ok(())
    }

    #[test]
    fn uninstall_claude_leaves_the_cli_alone_when_nothing_is_registered() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);
        let fake = FakeClaude::answering(true);

        uninstall_claude_with(&|a, input| fake.run(a, input))?;

        assert!(fake.calls.borrow().is_empty());
        Ok(())
    }
}

#[cfg(test)]
mod marked_section_tests {
    use super::*;

    #[test]
    fn remove_marked_section_strips_the_markers_and_their_body() {
        let out = remove_marked_section(
            "# A\n<!-- s -->\nbody\n<!-- e -->\n# B\n",
            "<!-- s -->",
            "<!-- e -->",
        );
        assert_eq!(out.as_deref(), Some("# A\n\n# B\n"));
    }

    /// An end marker above the start marker used to slice backwards.
    #[test]
    fn remove_marked_section_ignores_an_end_marker_before_the_start() {
        let text = "<!-- e -->\n# A\n<!-- s -->\nbody\n";
        assert_eq!(
            remove_marked_section(text, "<!-- s -->", "<!-- e -->"),
            None
        );
    }
}

#[cfg(test)]
mod register_codex_mcp_tests {
    use super::*;

    #[test]
    fn test_register_codex_mcp_new_file() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;

        let skrills_bin = temp.path().join("skrills");

        // Register MCP (creates new config.toml)
        register_codex_mcp(&codex_dir, &skrills_bin, false)?;

        let config_path = codex_dir.join("config.toml");
        assert!(config_path.exists());

        let content = fs::read_to_string(&config_path)?;
        assert!(content.contains("[mcp_servers.skrills]"));
        Ok(())
    }

    #[test]
    fn test_register_codex_mcp_already_registered() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;

        // Create existing config with skrills already registered
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "[mcp_servers.skrills]\ncommand = \"old-path\"",
        )?;

        let skrills_bin = temp.path().join("skrills");

        // Should not duplicate
        register_codex_mcp(&codex_dir, &skrills_bin, false)?;

        let content = fs::read_to_string(&config_path)?;
        let count = content.matches("[mcp_servers.skrills]").count();
        assert_eq!(count, 1);
        Ok(())
    }
}

#[cfg(test)]
mod uninstall_tests {
    use super::*;
    use std::fs;

    #[test]
    fn test_uninstall_claude_removes_hook() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(claude_dir.join("hooks"))?;

        // Create hook file
        let hook_path = claude_dir.join("hooks/prompt.on_user_prompt_submit");
        fs::write(&hook_path, "#!/bin/bash\necho test")?;

        // Uninstall should remove hook
        uninstall_claude_with(&|_, _| Err(std::io::Error::from(std::io::ErrorKind::NotFound)))?;

        assert!(!hook_path.exists());
        Ok(())
    }

    #[test]
    fn test_uninstall_claude_removes_mcp() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;

        // Create .mcp.json with skrills
        let mcp_path = claude_dir.join(".mcp.json");
        fs::write(
            &mcp_path,
            r#"{"mcpServers": {"skrills": {"command": "skrills"}, "other": {}}}"#,
        )?;

        // Uninstall should remove skrills entry
        uninstall_claude_with(&|_, _| Err(std::io::Error::from(std::io::ErrorKind::NotFound)))?;

        let content = fs::read_to_string(&mcp_path)?;
        assert!(!content.contains("skrills"));
        assert!(content.contains("other"));
        Ok(())
    }

    #[test]
    fn test_uninstall_codex_removes_agents_md_section() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;

        // Create AGENTS.md with skrills section
        let agents_path = codex_dir.join("AGENTS.md");
        fs::write(
            &agents_path,
            "# Start\n<!-- skrills-integration-start -->\nContent\n<!-- skrills-integration-end -->\n# Middle\n<!-- available_skills:start -->\nskills\n<!-- available_skills:end -->\n<!-- available_agents:start -->\nagents\n<!-- available_agents:end -->\n# End",
        )?;

        // Uninstall should remove skrills section
        uninstall_codex()?;

        let content = fs::read_to_string(&agents_path)?;
        assert!(!content.contains("skrills-integration"));
        assert!(!content.contains("available_skills"), "{content}");
        assert!(!content.contains("available_agents"), "{content}");
        assert!(content.contains("# Middle"));
        assert!(content.contains("# Start"));
        assert!(content.contains("# End"));
        Ok(())
    }

    #[test]
    fn test_uninstall_codex_removes_config_toml_section() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;

        // Create config.toml with skrills section (without the comment)
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "[mcp_servers.skrills]\ncommand = \"skrills\"\n\n[other]",
        )?;

        // Uninstall should remove skrills section
        uninstall_codex()?;

        let content = fs::read_to_string(&config_path)?;
        assert!(!content.contains("skrills"));
        assert!(content.contains("[other]"));
        Ok(())
    }
}

#[cfg(test)]
mod sync_universal_tests {
    use super::*;

    #[test]
    fn test_sync_universal_no_source() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let config = SetupConfig {
            clients: vec![Client::Claude],
            bin_dir: temp.path().join("bin"),
            reinstall: false,
            uninstall: false,
            add: false,
            yes: true,
            universal: true,
            mirror_source: Some(temp.path().join("nonexistent")),
            include_marketplace: false,
        };

        // Should handle missing source gracefully
        sync_universal(&config)?;
        Ok(())
    }

    /// The fallback copied the whole mirror source, so `~/.claude` secrets and
    /// transcripts landed in the shared skills directory. Only skills belong
    /// there, and they must land even with no installed binary to shell out to.
    #[test]
    fn sync_universal_copies_skills_and_nothing_else() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let claude = temp.path().join(".claude");
        fs::create_dir_all(claude.join("skills/demo"))?;
        fs::write(claude.join("skills/demo/SKILL.md"), "demo")?;
        fs::write(claude.join(".credentials.json"), "{\"token\":\"secret\"}")?;
        fs::create_dir_all(claude.join("projects/p"))?;
        fs::write(claude.join("projects/p/session.jsonl"), "transcript")?;

        let config = SetupConfig {
            clients: vec![Client::Claude],
            bin_dir: temp.path().join("bin"),
            reinstall: false,
            uninstall: false,
            add: false,
            yes: true,
            universal: true,
            mirror_source: None,
            include_marketplace: false,
        };
        sync_universal(&config)?;

        // `~/.agents/skills` is the directory Codex, Cursor and Copilot CLI
        // load; each skill sits one level deep, named after its folder.
        let agent_skills = temp.path().join(".agents/skills");
        let demo = fs::read_to_string(agent_skills.join("demo/SKILL.md"))?;
        assert!(demo.contains("name: demo"), "{demo}");
        assert!(!temp.path().join(".agent").exists());
        assert!(!agent_skills.join(".credentials.json").exists());
        assert!(!agent_skills.join("projects").exists());
        Ok(())
    }

    fn universal_config(temp: &TempDir, include_marketplace: bool) -> SetupConfig {
        SetupConfig {
            clients: vec![Client::Claude],
            bin_dir: temp.path().join("bin"),
            reinstall: false,
            uninstall: false,
            add: false,
            yes: true,
            universal: true,
            mirror_source: None,
            include_marketplace,
        }
    }

    fn write_marketplace_skill(temp: &TempDir) -> Result<()> {
        let skill = temp
            .path()
            .join(".claude/plugins/marketplaces/a/plugins/b/skills/market");
        fs::create_dir_all(&skill)?;
        fs::write(
            skill.join("SKILL.md"),
            "---\nname: market\ndescription: marketplace skill\n---\nbody\n",
        )?;
        Ok(())
    }

    /// `setup --universal --include-marketplace` copies marketplace skills
    /// the way `sync --include-marketplace` does.
    #[test]
    fn sync_universal_copies_marketplace_skills_when_included() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);
        write_marketplace_skill(&temp)?;

        sync_universal(&universal_config(&temp, true))?;

        assert!(temp.path().join(".agents/skills/market/SKILL.md").exists());
        Ok(())
    }

    /// Marketplace skills belong to plugins that are not installed, so the
    /// default leaves them out.
    #[test]
    fn sync_universal_skips_marketplace_skills_by_default() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);
        write_marketplace_skill(&temp)?;

        sync_universal(&universal_config(&temp, false))?;

        assert!(!temp.path().join(".agents/skills/market").exists());
        Ok(())
    }
}

#[cfg(test)]
mod mcp_json_tests {
    use super::*;

    /// A config that does not parse used to be replaced by `{}` and written
    /// back, deleting every other server the user had registered.
    #[test]
    fn read_mcp_json_refuses_a_file_that_does_not_parse() -> Result<()> {
        let temp = create_test_home()?;
        let path = temp.path().join("mcp.json");
        let original = "{\"mcpServers\": {\"other\": {}},}";
        fs::write(&path, original)?;

        let err = read_mcp_json(&path).expect_err("a trailing comma should be an error");
        assert!(format!("{err:#}").contains("mcp.json"), "got: {err:#}");
        assert_eq!(fs::read_to_string(&path)?, original);
        Ok(())
    }

    #[test]
    fn read_mcp_json_refuses_a_root_that_is_not_an_object() -> Result<()> {
        let temp = create_test_home()?;
        let path = temp.path().join("mcp.json");
        fs::write(&path, "[]")?;

        assert!(read_mcp_json(&path).is_err());
        Ok(())
    }

    #[test]
    fn read_mcp_json_treats_a_missing_file_as_empty() -> Result<()> {
        let temp = create_test_home()?;
        let config = read_mcp_json(&temp.path().join("absent.json"))?;
        assert!(config.is_empty());
        Ok(())
    }

    #[test]
    fn add_mcp_server_entry_refuses_a_non_object_mcp_servers() {
        let mut config = serde_json::Map::new();
        config.insert("mcpServers".into(), serde_json::json!([]));
        assert!(add_mcp_server_entry(&mut config, Path::new("/bin/skrills")).is_err());
    }

    #[test]
    fn register_cursor_mcp_keeps_a_malformed_file_untouched() -> Result<()> {
        let temp = create_test_home()?;
        let original = "{\"mcpServers\": {\"other\": {}},}";
        fs::write(temp.path().join("mcp.json"), original)?;

        assert!(register_cursor_mcp(temp.path(), Path::new("/bin/skrills"), false).is_err());
        assert_eq!(fs::read_to_string(temp.path().join("mcp.json"))?, original);
        Ok(())
    }

    #[test]
    fn register_copilot_mcp_keeps_other_servers() -> Result<()> {
        let temp = create_test_home()?;
        fs::write(
            temp.path().join("mcp-config.json"),
            r#"{"mcpServers": {"other": {"command": "other"}}, "keep": 1}"#,
        )?;

        register_copilot_mcp(temp.path(), Path::new("/bin/skrills"), false)?;

        let parsed: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(temp.path().join("mcp-config.json"))?)?;
        assert_eq!(parsed["mcpServers"]["other"]["command"], "other");
        assert_eq!(parsed["mcpServers"]["skrills"]["command"], "/bin/skrills");
        assert_eq!(parsed["keep"], 1);
        Ok(())
    }
}

#[cfg(test)]
mod codex_toml_tests {
    use super::*;

    /// Setup writes a comment above the table, and uninstall used to stop at
    /// the table header right after it, leaving the registration in place.
    #[test]
    fn register_then_uninstall_codex_removes_the_registration() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;
        let config_path = codex_dir.join("config.toml");
        fs::write(&config_path, "model = \"o3\"\n\n[other]\nkey = 1\n")?;

        register_codex_mcp(&codex_dir, &temp.path().join("skrills"), false)?;
        assert!(is_setup(Client::Codex)?);

        uninstall_codex()?;

        let content = fs::read_to_string(&config_path)?;
        assert!(!is_setup(Client::Codex)?, "still registered:\n{content}");
        assert!(!content.contains("Skrills MCP server"), "{content}");
        assert!(content.contains("[other]"), "{content}");
        assert!(content.contains("model = \"o3\""), "{content}");
        let parsed: toml::Table = toml::from_str(&content)?;
        assert!(parsed.get("mcp_servers").is_none(), "{content}");
        Ok(())
    }

    #[test]
    fn uninstall_codex_keeps_tables_that_follow_the_registration() -> Result<()> {
        let _guard = env_guard();
        let temp = create_test_home()?;
        let _home = set_test_home(&temp);

        let codex_dir = temp.path().join(".codex");
        fs::create_dir_all(&codex_dir)?;
        let config_path = codex_dir.join("config.toml");
        fs::write(
            &config_path,
            "[mcp_servers.skrills]\ncommand = \"skrills\"\nargs = [\"serve\"]\n\n[mcp_servers.other]\ncommand = \"other\"\n",
        )?;

        uninstall_codex()?;

        let parsed: toml::Table = toml::from_str(&fs::read_to_string(&config_path)?)?;
        let servers = parsed["mcp_servers"].as_table().unwrap();
        assert!(servers.get("skrills").is_none());
        assert!(servers.get("other").is_some());
        Ok(())
    }

    /// A Windows path carries backslashes, which a basic TOML string reads as
    /// escapes; the file must still parse and name the same path.
    #[test]
    fn register_codex_mcp_escapes_the_binary_path() -> Result<()> {
        let temp = create_test_home()?;
        let bin = PathBuf::from(r"C:\Users\me\.codex\bin\skrills.exe");

        register_codex_mcp(temp.path(), &bin, false)?;

        let parsed: toml::Table =
            toml::from_str(&fs::read_to_string(temp.path().join("config.toml"))?)?;
        assert_eq!(
            parsed["mcp_servers"]["skrills"]["command"].as_str(),
            Some(r"C:\Users\me\.codex\bin\skrills.exe")
        );
        Ok(())
    }

    #[test]
    fn installed_binary_name_carries_the_platform_suffix() {
        assert_eq!(
            installed_binary_path(Path::new("/opt/bin")),
            Path::new("/opt/bin").join(format!("skrills{}", std::env::consts::EXE_SUFFIX))
        );
    }

    fn feature_config(initial: &str) -> Result<(TempDir, PathBuf)> {
        let temp = create_test_home()?;
        let path = temp.path().join("config.toml");
        fs::write(&path, initial)?;
        Ok((temp, path))
    }

    /// `skills_dir` starts with `skills` but is a different key.
    #[test]
    fn feature_flag_leaves_keys_that_only_start_with_skills() -> Result<()> {
        let (_temp, path) = feature_config("[features]\nskills_dir = \"x\"\n")?;

        ensure_codex_skills_feature_enabled(&path)?;

        let parsed: toml::Table = toml::from_str(&fs::read_to_string(&path)?)?;
        assert_eq!(parsed["features"]["skills_dir"].as_str(), Some("x"));
        assert_eq!(parsed["features"]["skills"].as_bool(), Some(true));
        Ok(())
    }

    /// An array-of-tables header ends `[features]` like any other header.
    #[test]
    fn feature_flag_stops_at_an_array_of_tables_header() -> Result<()> {
        let (_temp, path) =
            feature_config("[features]\nother = 1\n\n[[profiles]]\nname = \"a\"\n")?;

        ensure_codex_skills_feature_enabled(&path)?;

        let parsed: toml::Table = toml::from_str(&fs::read_to_string(&path)?)?;
        assert_eq!(parsed["features"]["skills"].as_bool(), Some(true));
        let profile = parsed["profiles"].as_array().unwrap()[0]
            .as_table()
            .unwrap();
        assert!(profile.get("skills").is_none(), "{profile:?}");
        Ok(())
    }

    /// Inline and dotted forms that already enable skills must be left alone;
    /// appending a `[features]` table would make the file invalid.
    #[test]
    fn feature_flag_accepts_inline_and_dotted_forms() -> Result<()> {
        for initial in ["features = { skills = true }\n", "features.skills = true\n"] {
            let (_temp, path) = feature_config(initial)?;
            ensure_codex_skills_feature_enabled(&path)?;
            assert_eq!(
                fs::read_to_string(&path)?,
                initial,
                "should not rewrite an enabled flag"
            );
        }
        Ok(())
    }

    /// A form the line editor cannot change safely must not be rewritten into
    /// a file Codex can no longer parse.
    #[test]
    fn feature_flag_refuses_to_write_an_invalid_file() -> Result<()> {
        let initial = "features = { other = 1 }\n";
        let (_temp, path) = feature_config(initial)?;

        assert!(ensure_codex_skills_feature_enabled(&path).is_err());
        assert_eq!(fs::read_to_string(&path)?, initial);
        Ok(())
    }

    #[test]
    fn feature_flag_is_idempotent() -> Result<()> {
        let (_temp, path) = feature_config("model = \"o3\"\n")?;
        ensure_codex_skills_feature_enabled(&path)?;
        let once = fs::read_to_string(&path)?;
        ensure_codex_skills_feature_enabled(&path)?;
        assert_eq!(fs::read_to_string(&path)?, once);
        let parsed: toml::Table = toml::from_str(&once)?;
        assert_eq!(parsed["features"]["skills"].as_bool(), Some(true));
        Ok(())
    }
}

/// F8: a reinstall with a new `--bin-dir` left every client starting the old
/// binary.
#[cfg(test)]
mod reinstall_tests {
    use super::*;

    #[test]
    fn replacing_a_json_registration_updates_only_the_command() -> Result<()> {
        let temp = create_test_home()?;
        let path = temp.path().join("mcp.json");
        fs::write(
            &path,
            r#"{"mcpServers":{"skrills":{"type":"stdio","command":"/old/skrills","args":["serve"],"env":{"A":"1"}}}}"#,
        )?;

        register_json_mcp(&path, stdio_entry(Path::new("/new/skrills")), true)?;

        let value: serde_json::Value = serde_json::from_str(&fs::read_to_string(&path)?)?;
        assert_eq!(value["mcpServers"]["skrills"]["command"], "/new/skrills");
        assert_eq!(value["mcpServers"]["skrills"]["env"]["A"], "1");
        Ok(())
    }

    #[test]
    fn replacing_a_codex_registration_updates_only_the_command() -> Result<()> {
        let temp = create_test_home()?;
        let path = temp.path().join("config.toml");
        fs::write(
            &path,
            "[mcp_servers.skrills]\n# pinned\ncommand = \"/old/skrills\"\nargs = [\"serve\"]\n\n[mcp_servers.other]\ncommand = \"o\"\n",
        )?;

        register_codex_mcp(temp.path(), Path::new("/new/skrills"), true)?;

        let text = fs::read_to_string(&path)?;
        let table: toml::Table = toml::from_str(&text)?;
        let servers = &table["mcp_servers"];
        assert_eq!(servers["skrills"]["command"].as_str(), Some("/new/skrills"));
        assert_eq!(servers["other"]["command"].as_str(), Some("o"));
        assert!(text.contains("# pinned"), "{text}");
        Ok(())
    }

    /// `claude mcp add` refuses a name it already has ("already exists in
    /// user config"), so a stale registration has to be removed first.
    #[test]
    fn replacing_a_claude_registration_removes_it_then_adds_the_new_command() -> Result<()> {
        let temp = create_test_home()?;
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;
        fs::write(
            temp.path().join(".claude.json"),
            r#"{"mcpServers":{"skrills":{"type":"stdio","command":"/old/skrills","args":["serve"],"env":{"A":"1"}}}}"#,
        )?;
        let calls = std::cell::RefCell::new(Vec::<(Vec<String>, Option<String>)>::new());

        register_claude_mcp_with(
            &claude_dir,
            Path::new("/new/skrills"),
            true,
            &|args, input| {
                let args = args.iter().map(|a| a.to_string_lossy().into_owned());
                calls
                    .borrow_mut()
                    .push((args.collect(), input.map(str::to_string)));
                Ok(ClaudeCliOutcome {
                    success: true,
                    stderr: String::new(),
                })
            },
        )?;

        let calls = calls.into_inner();
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert_eq!(calls[0].0, ["mcp", "remove", "--scope", "user", "skrills"]);
        // On stdin, not in the arguments, which other users can read.
        assert_eq!(
            calls[1].0,
            ["mcp", "add-json", "--scope", "user", "skrills", "-"]
        );
        let entry: serde_json::Value = serde_json::from_str(calls[1].1.as_deref().unwrap())?;
        assert_eq!(entry["command"], "/new/skrills");
        assert_eq!(entry["env"]["A"], "1");
        assert!(!claude_dir.join(".mcp.json").exists());
        Ok(())
    }

    /// An older Claude Code takes `-` for the JSON itself and fails, after
    /// the old entry is already gone.
    #[test]
    fn a_failed_claude_replacement_puts_the_old_entry_back() -> Result<()> {
        let temp = create_test_home()?;
        let claude_dir = temp.path().join(".claude");
        fs::create_dir_all(&claude_dir)?;
        let config = temp.path().join(".claude.json");
        let before = serde_json::json!({
            "theme": "dark",
            "mcpServers": {"skrills": {"command": "/old/skrills", "env": {"A": "1"}}}
        });
        fs::write(&config, before.to_string())?;

        let result =
            register_claude_mcp_with(&claude_dir, Path::new("/new/skrills"), true, &|args, _| {
                let removing = args.contains(&OsStr::new("remove"));
                if removing {
                    fs::write(&config, r#"{"theme":"dark","mcpServers":{}}"#)?;
                }
                Ok(ClaudeCliOutcome {
                    success: removing,
                    stderr: "Invalid input".to_string(),
                })
            });

        let error = format!("{:#}", result.unwrap_err());
        assert!(error.contains("was restored"), "{error}");
        let after: serde_json::Value = serde_json::from_str(&fs::read_to_string(&config)?)?;
        assert_eq!(after, before);
        Ok(())
    }
}

/// A new client config can hold MCP `env` secrets, so only its owner may
/// read it, whatever the umask.
#[cfg(unix)]
#[test]
fn a_new_config_file_is_private() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir()?;
    let config = temp.path().join("config.json");
    write_user_file(&config, "{}")?;
    assert_eq!(fs::metadata(&config)?.permissions().mode() & 0o777, 0o600);

    // One that exists keeps the mode its owner gave it.
    fs::set_permissions(&config, fs::Permissions::from_mode(0o644))?;
    write_user_file(&config, "{\"a\":1}")?;
    assert_eq!(fs::metadata(&config)?.permissions().mode() & 0o777, 0o644);
    Ok(())
}

/// F9: copying over a running binary fails with "Text file busy", and an
/// MCP client keeps the installed one running.
#[cfg(target_os = "linux")]
#[test]
fn install_binary_replaces_a_binary_that_is_running() -> Result<()> {
    let _guard = env_guard();
    let home = create_test_home()?;
    let _home = set_test_home(&home);
    let bin_dir = home.path().join("bin");
    fs::create_dir_all(&bin_dir)?;
    let installed = installed_binary_path(&bin_dir);
    fs::copy("/bin/sleep", &installed)?;
    let new_exe = home.path().join("new-skrills");
    fs::write(&new_exe, b"new binary")?;
    let mut running = Command::new(&installed).arg("30").spawn()?;

    let result = install_binary(&bin_dir, &new_exe);
    running.kill()?;
    running.wait()?;

    result?;
    assert_eq!(fs::read(&installed)?, b"new binary");
    assert_eq!(fs::read_dir(&bin_dir)?.count(), 1, "temp file left behind");
    Ok(())
}

/// F11: the comment above the next table belongs to the user, not to us.
#[test]
fn removing_the_codex_table_keeps_the_comment_above_the_next_one() {
    let content = "[mcp_servers.skrills]\ncommand = \"s\"\n\n# my note\n[mcp_servers.other]\ncommand = \"o\"\n";

    let out = remove_codex_mcp_table(content).unwrap();

    assert_eq!(out, "# my note\n[mcp_servers.other]\ncommand = \"o\"\n");
}

/// F12: `--uninstall` needs no client, bin dir or sync answer: it removes
/// what is configured.
#[test]
fn uninstall_without_a_client_asks_nothing() -> Result<()> {
    let config = interactive_setup(None, None, false, true, false, true, false, None, false)?;

    assert!(config.clients.is_empty());
    assert!(config.uninstall);
    Ok(())
}

/// The CLI passes no client to `--uninstall`, so this is the path it takes:
/// find what is configured and remove it. Claude is left unseeded, as
/// removing it runs the `claude` CLI.
#[test]
fn uninstall_without_a_client_removes_every_configured_one() -> Result<()> {
    let _guard = env_guard();
    let home = create_test_home()?;
    let _home = set_test_home(&home);
    let cursor = home.path().join(".cursor/mcp.json");
    let codex = home.path().join(".codex/config.toml");
    fs::create_dir_all(cursor.parent().unwrap())?;
    fs::create_dir_all(codex.parent().unwrap())?;
    register_json_mcp(&cursor, stdio_entry(Path::new("/opt/skrills")), false)?;
    fs::write(&codex, "[mcp_servers.skrills]\ncommand = \"s\"\n")?;

    run_setup(interactive_setup(
        None, None, false, true, false, true, false, None, false,
    )?)?;

    assert!(!cursor.exists());
    assert!(!codex.exists());
    Ok(())
}

/// A rewrite replaces the file, so a crash part way cannot leave the user's
/// config truncated; a symlinked config stays a link and keeps its mode.
#[cfg(unix)]
#[test]
fn config_rewrite_is_atomic_and_keeps_a_symlink_and_its_mode() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let temp = create_test_home()?;
    let real = temp.path().join("dotfiles.json");
    fs::write(&real, "{}")?;
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600))?;
    let witness = temp.path().join("witness");
    fs::hard_link(&real, &witness)?;
    let link = temp.path().join("mcp.json");
    std::os::unix::fs::symlink(&real, &link)?;

    register_json_mcp(&link, stdio_entry(Path::new("/opt/skrills")), false)?;

    assert!(fs::symlink_metadata(&link)?.file_type().is_symlink());
    assert!(fs::read_to_string(&real)?.contains("/opt/skrills"));
    assert_eq!(fs::metadata(&real)?.permissions().mode() & 0o777, 0o600);
    assert_eq!(fs::read_to_string(&witness)?, "{}", "rewritten in place");
    Ok(())
}

#[test]
fn replacing_a_codex_command_finds_a_header_with_a_trailing_comment() -> Result<()> {
    let temp = create_test_home()?;
    let config = temp.path().join("config.toml");
    fs::write(
        &config,
        "[mcp_servers.skrills] # mine\ncommand = \"/old/skrills\"\n",
    )?;

    register_codex_mcp(temp.path(), Path::new("/new/skrills"), true)?;

    assert!(fs::read_to_string(&config)?.contains("command = \"/new/skrills\""));
    Ok(())
}

/// Setup and uninstall over whole client lists, with a `claude` CLI that
/// edits the test home's `~/.claude.json` as the real one does. Not on
/// Windows, where the home directory ignores `HOME` and these would edit the
/// developer's own configs.
#[cfg(all(test, not(windows)))]
mod run_tests {
    use super::*;
    use serde_json::{json, Value};
    use skrills_test_utils::{set_env_var, EnvVarGuard};
    use std::cell::{Cell, RefCell};

    struct Rig {
        home: TempDir,
        /// Restored in this order, then the lock is let go.
        _env: Vec<EnvVarGuard>,
        _lock: std::sync::MutexGuard<'static, ()>,
        calls: RefCell<Vec<String>>,
        /// Whether the CLI refuses `add` and `add-json`.
        refuse_add: Cell<bool>,
        refuse_remove: Cell<bool>,
        /// Runs once `remove` is done.
        after_remove: RefCell<Option<Box<dyn Fn()>>>,
    }

    impl Rig {
        fn new() -> Self {
            let lock = env_guard();
            let home = create_test_home().unwrap();
            let env = vec![
                set_test_home(&home),
                set_env_var(
                    "COPILOT_HOME",
                    Some(home.path().join(".copilot").to_str().unwrap()),
                ),
                set_env_var("XDG_CONFIG_HOME", None),
                set_env_var("CODEX_HOME", None),
            ];
            Self {
                home,
                _env: env,
                _lock: lock,
                calls: RefCell::new(Vec::new()),
                refuse_add: Cell::new(false),
                refuse_remove: Cell::new(false),
                after_remove: RefCell::new(None),
            }
        }

        fn path(&self, relative: &str) -> PathBuf {
            self.home.path().join(relative)
        }

        fn put(&self, relative: &str, content: &str) -> PathBuf {
            let path = self.path(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, content).unwrap();
            path
        }

        fn read(&self, relative: &str) -> String {
            fs::read_to_string(self.path(relative)).unwrap()
        }

        fn json(&self, relative: &str) -> Value {
            serde_json::from_str(&self.read(relative)).unwrap()
        }

        /// A file at `relative` standing in for a skrills binary.
        fn binary(&self, relative: &str) -> PathBuf {
            let exe = format!("{relative}{}", std::env::consts::EXE_SUFFIX);
            self.put(&exe, "a skrills binary")
        }

        fn claude(
            &self,
            args: &[&OsStr],
            input: Option<&str>,
        ) -> std::io::Result<ClaudeCliOutcome> {
            let words: Vec<String> = args
                .iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect();
            self.calls.borrow_mut().push(words.join(" "));
            let refused = Ok(ClaudeCliOutcome {
                success: false,
                stderr: "boom".to_string(),
            });
            let entry = match words[1].as_str() {
                "remove" if self.refuse_remove.get() => return refused,
                "remove" => None,
                _ if self.refuse_add.get() => return refused,
                "add-json" => Some(serde_json::from_str(input.unwrap()).unwrap()),
                _ => Some(json!({"command": words[8], "args": ["serve"]})),
            };
            let path = self.path(".claude.json");
            let mut root: Value = fs::read_to_string(&path)
                .map(|text| serde_json::from_str(&text).unwrap())
                .unwrap_or_else(|_| json!({"mcpServers": {}}));
            let servers = root["mcpServers"].as_object_mut().unwrap();
            match entry {
                Some(entry) => servers.insert("skrills".to_string(), entry),
                None => servers.remove("skrills"),
            };
            fs::write(&path, root.to_string()).unwrap();
            if words[1] == "remove" {
                if let Some(hook) = self.after_remove.borrow().as_ref() {
                    hook();
                }
            }
            Ok(ClaudeCliOutcome {
                success: true,
                stderr: String::new(),
            })
        }

        /// `skrills setup --yes` run from `exe`, installing into its directory.
        fn setup(&self, clients: &[Client], exe: &Path, reinstall: bool) -> Result<()> {
            self.setup_into(clients, exe, exe.parent().unwrap(), reinstall)
        }

        fn setup_into(
            &self,
            clients: &[Client],
            exe: &Path,
            bin_dir: &Path,
            reinstall: bool,
        ) -> Result<()> {
            let config = SetupConfig {
                reinstall,
                ..self.config(clients, bin_dir)
            };
            run_setup_with(&config, exe, &|args, input| self.claude(args, input))
        }

        fn uninstall(&self, clients: &[Client]) -> Result<()> {
            let config = SetupConfig {
                uninstall: true,
                ..self.config(clients, Path::new(""))
            };
            run_setup_with(&config, Path::new("skrills"), &|args, input| {
                self.claude(args, input)
            })
        }

        fn config(&self, clients: &[Client], bin_dir: &Path) -> SetupConfig {
            SetupConfig {
                clients: clients.to_vec(),
                bin_dir: bin_dir.to_path_buf(),
                reinstall: false,
                uninstall: false,
                add: false,
                yes: true,
                universal: false,
                mirror_source: None,
                include_marketplace: false,
            }
        }

        /// Registers `command` for `client` the way setup would have.
        fn register(&self, client: Client, command: &Path) {
            let entry = json!({"command": command, "args": ["serve"], "env": {"KEEP": "1"}});
            let servers = json!({"mcpServers": {"skrills": entry}}).to_string();
            match client {
                Client::Claude => self.put(".claude.json", &servers),
                Client::Codex => self.put(
                    ".codex/config.toml",
                    &format!(
                        "[mcp_servers.skrills]\ncommand = {}\nenv = {{ KEEP = \"1\" }}\n",
                        toml::Value::String(command.display().to_string())
                    ),
                ),
                Client::Copilot => self.put(".copilot/mcp-config.json", &servers),
                Client::Cursor => self.put(".cursor/mcp.json", &servers),
            };
        }

        fn registered(&self, client: Client) -> Value {
            match client {
                Client::Claude => self.json(".claude.json")["mcpServers"]["skrills"].clone(),
                Client::Codex => {
                    let table: Value = toml::from_str(&self.read(".codex/config.toml")).unwrap();
                    table["mcp_servers"]["skrills"].clone()
                }
                Client::Copilot => {
                    self.json(".copilot/mcp-config.json")["mcpServers"]["skrills"].clone()
                }
                Client::Cursor => self.json(".cursor/mcp.json")["mcpServers"]["skrills"].clone(),
            }
        }
    }

    const EVERY: [Client; 4] = [
        Client::Claude,
        Client::Codex,
        Client::Copilot,
        Client::Cursor,
    ];

    /// Reinstalling is what moves a registration the user pointed elsewhere.
    #[test]
    fn a_reinstall_points_every_client_at_the_new_binary() {
        let rig = Rig::new();
        let own = rig.binary("custom/skrills");
        let new = rig.binary("new/skrills");
        for client in EVERY {
            rig.register(client, &own);
        }

        rig.setup(&EVERY, &new, true).unwrap();

        for client in EVERY {
            let entry = rig.registered(client);
            assert_eq!(entry["command"], json!(new), "{client:?}");
            assert_eq!(entry["env"]["KEEP"], "1", "{client:?}");
        }
    }

    #[test]
    fn setup_leaves_a_registration_of_the_users_own_binary() {
        let rig = Rig::new();
        let own = rig.binary("custom/skrills");
        let new = rig.binary(".skrills/bin/skrills");
        for client in EVERY {
            rig.register(client, &own);
        }

        rig.setup(&EVERY, &new, false).unwrap();

        for client in EVERY {
            assert_eq!(rig.registered(client)["command"], json!(own), "{client:?}");
        }
    }

    /// An installer that puts a release in another directory than the last one
    /// used, then runs `setup --yes`, left every client on the old release.
    #[test]
    fn setup_moves_a_registration_from_another_directory_setup_installs_into() {
        let rig = Rig::new();
        let old = rig.binary(".codex/bin/skrills");
        let new = rig.binary(".skrills/bin/skrills");
        for client in EVERY {
            rig.register(client, &old);
        }

        rig.setup(&EVERY, &new, false).unwrap();

        for client in EVERY {
            let entry = rig.registered(client);
            assert_eq!(entry["command"], json!(new), "{client:?}");
            assert_eq!(entry["env"]["KEEP"], "1", "{client:?}");
        }
    }

    #[test]
    fn setup_repairs_a_registration_whose_binary_is_gone() {
        let rig = Rig::new();
        let gone = rig.path("gone/skrills");
        let new = rig.binary(".skrills/bin/skrills");
        for client in EVERY {
            rig.register(client, &gone);
        }

        rig.setup(&EVERY, &new, false).unwrap();

        for client in EVERY {
            assert_eq!(rig.registered(client)["command"], json!(new), "{client:?}");
        }
    }

    /// `setup --yes` from a build tree installs into a default directory; that
    /// alone is no reason to move a client off its installed release.
    #[test]
    fn setup_run_from_elsewhere_leaves_an_installed_release_registered() {
        let rig = Rig::new();
        let installed = rig.binary(".skrills/bin/skrills");
        let build = rig.binary("src/target/debug/skrills");
        rig.register(Client::Cursor, &installed);

        rig.setup_into(&[Client::Cursor], &build, &rig.path(".cursor/bin"), false)
            .unwrap();

        assert_eq!(rig.registered(Client::Cursor)["command"], json!(installed));
    }

    /// A server reached by `url` has no command to be stale.
    #[test]
    fn setup_leaves_a_remote_registration() {
        let rig = Rig::new();
        let before = r#"{"mcpServers":{"skrills":{"url":"http://localhost:3000/mcp"}}}"#;
        rig.put(".cursor/mcp.json", before);

        rig.setup(
            &[Client::Cursor],
            &rig.binary(".skrills/bin/skrills"),
            false,
        )
        .unwrap();

        assert_eq!(rig.read(".cursor/mcp.json"), before);
    }

    /// The old registration still works, so a refusal to move it unasked is
    /// not a failed setup.
    #[test]
    fn an_unasked_claude_update_that_is_refused_is_not_an_error() {
        let rig = Rig::new();
        let old = rig.binary(".codex/bin/skrills");
        rig.register(Client::Claude, &old);
        rig.refuse_add.set(true);

        rig.setup(
            &[Client::Claude],
            &rig.binary(".skrills/bin/skrills"),
            false,
        )
        .unwrap();

        assert_eq!(rig.registered(Client::Claude)["command"], json!(old));
        assert!(rig
            .setup(&[Client::Claude], &rig.binary(".skrills/bin/skrills"), true)
            .is_err());
    }

    /// One client's broken config used to stop the clients after it.
    #[test]
    fn setup_reaches_every_client_and_names_the_ones_that_failed() {
        let rig = Rig::new();
        rig.put(".codex/config.toml", "not = = toml");
        rig.put(".copilot/mcp-config.json", "{,}");

        let error = rig
            .setup(&EVERY, &rig.binary("new/skrills"), false)
            .unwrap_err();

        let error = format!("{error:#}");
        assert!(
            error.contains("codex") && error.contains("copilot"),
            "{error}"
        );
        assert!(error.contains("config.toml"), "no reason given: {error}");
        assert!(
            !error.contains("cursor") && !error.contains("claude:"),
            "{error}"
        );
        assert!(rig.registered(Client::Claude).is_object());
        assert!(rig.registered(Client::Cursor).is_object());
        assert_eq!(rig.read(".codex/config.toml"), "not = = toml");
    }

    #[test]
    fn uninstall_reaches_every_client_and_names_the_ones_that_failed() {
        for clients in [&EVERY[..], &[]] {
            let rig = Rig::new();
            for client in EVERY {
                rig.register(client, Path::new("/opt/skrills"));
            }
            rig.put(".codex/config.toml", "[mcp_servers.skrills]\nnot = = toml");
            rig.refuse_remove.set(true);

            let error = format!("{:#}", rig.uninstall(clients).unwrap_err());

            assert!(
                error.contains("codex") && error.contains("claude"),
                "{error}"
            );
            assert!(!error.contains("cursor"), "{error}");
            assert!(!rig.path(".cursor/mcp.json").exists());
            assert!(!rig.path(".copilot/mcp-config.json").exists());
        }
    }

    /// Reading a broken `~/.claude.json` as "not registered" made setup add a
    /// second registration and uninstall report success.
    #[test]
    fn an_unreadable_config_is_not_taken_for_an_unregistered_client() {
        let rig = Rig::new();
        for file in [
            ".claude.json",
            ".cursor/mcp.json",
            ".copilot/mcp-config.json",
        ] {
            rig.put(file, "{\"mcpServers\": {,}");
        }
        for client in [Client::Claude, Client::Cursor, Client::Copilot] {
            let error = is_setup(client).expect_err("the config does not parse");
            assert!(format!("{error:#}").contains("not valid JSON"), "{error:#}");
        }

        assert!(rig
            .setup(&[Client::Claude], &rig.binary("new/skrills"), false)
            .is_err());
        assert!(rig.uninstall(&[]).is_err());
        assert!(rig.calls.borrow().is_empty(), "{:?}", rig.calls.borrow());
        assert!(!rig.path(".claude/.mcp.json").exists());
    }

    /// A server named skrills elsewhere in the file is not a registration.
    #[test]
    fn a_mention_of_skrills_is_not_a_registration() {
        let rig = Rig::new();
        let other =
            r#"{"mcpServers":{"other":{"command":"x","args":["skrills"]}},"seen":["skrills"]}"#;
        rig.put(".cursor/mcp.json", other);
        rig.put(".copilot/mcp-config.json", other);
        rig.put(".claude/.mcp.json", other);
        rig.put(
            ".codex/config.toml",
            "# [mcp_servers.skrills]\n# command = \"skrills\"\n",
        );

        for client in EVERY {
            assert!(!is_setup(client).unwrap(), "{client:?}");
        }
    }

    /// A relative `--bin-dir` was registered as given, so a client started
    /// from another directory found no binary.
    #[test]
    fn a_relative_bin_dir_is_made_absolute() {
        let config = interactive_setup(
            Some("cursor".into()),
            Some("some/bin".into()),
            false,
            false,
            false,
            true,
            false,
            None,
            false,
        )
        .unwrap();

        assert_eq!(
            config.bin_dir,
            std::env::current_dir().unwrap().join("some/bin")
        );
    }

    /// Copilot CLI reads `mcp-config.json`; releases before this one wrote
    /// `mcp_servers.json`, which it never opens.
    #[test]
    fn copilot_is_registered_in_the_file_copilot_reads() {
        let rig = Rig::new();
        rig.put(
            ".copilot/mcp_servers.json",
            r#"{"mcpServers":{"skrills":{"command":"/old/skrills"},"other":{"command":"o"}}}"#,
        );
        assert!(!is_setup(Client::Copilot).unwrap());
        let new = rig.binary("new/skrills");

        rig.setup(&[Client::Copilot], &new, false).unwrap();

        assert!(is_setup(Client::Copilot).unwrap());
        assert_eq!(
            rig.registered(Client::Copilot),
            json!({"type": "local", "command": new, "args": ["serve"], "tools": ["*"]})
        );
        assert_eq!(
            rig.json(".copilot/mcp_servers.json"),
            json!({"mcpServers": {"other": {"command": "o"}}})
        );
    }

    #[test]
    fn a_registered_copilot_still_loses_its_legacy_entry() {
        let rig = Rig::new();
        let new = rig.binary("new/skrills");
        rig.register(Client::Copilot, &new);
        let legacy = r#"{"mcpServers":{"skrills":{"command":"/old/skrills"}}}"#;
        rig.put(".copilot/mcp_servers.json", legacy);

        rig.setup(&[Client::Copilot], &new, false).unwrap();

        assert!(!rig.path(".copilot/mcp_servers.json").exists());
    }

    /// Copilot never reads the old file, so setup does not fail over it.
    #[test]
    fn a_broken_legacy_copilot_file_does_not_stop_setup() {
        let rig = Rig::new();
        rig.put(".copilot/mcp_servers.json", "{,}");

        rig.setup(&[Client::Copilot], &rig.binary("new/skrills"), false)
            .unwrap();

        assert!(is_setup(Client::Copilot).unwrap());
        assert_eq!(rig.read(".copilot/mcp_servers.json"), "{,}");
    }

    #[test]
    fn uninstall_finds_and_removes_both_copilot_registrations() {
        for registered in [true, false] {
            let rig = Rig::new();
            if registered {
                rig.register(Client::Copilot, Path::new("/opt/skrills"));
            }
            rig.put(
                ".copilot/mcp_servers.json",
                r#"{"mcpServers":{"skrills":{"command":"/old/skrills"},"other":{"command":"o"}}}"#,
            );

            rig.uninstall(&[]).unwrap();

            assert!(!is_setup(Client::Copilot).unwrap());
            assert_eq!(
                rig.json(".copilot/mcp_servers.json"),
                json!({"mcpServers": {"other": {"command": "o"}}})
            );
        }
    }

    const BACKUP: &str = ".claude.json.skrills-backup";

    /// Between `remove` and `add-json` the only copy of the user's `env` was
    /// in memory, so a crash lost it.
    #[cfg(unix)]
    #[test]
    fn the_old_claude_entry_is_on_disk_while_it_is_replaced() {
        use std::os::unix::fs::PermissionsExt;
        let rig = Rig::new();
        let old = rig.binary("custom/skrills");
        rig.register(Client::Claude, &old);
        // A leftover readable by others must not lend its mode to the secrets.
        let leftover = rig.put(BACKUP, "{}");
        fs::set_permissions(&leftover, fs::Permissions::from_mode(0o644)).unwrap();
        let seen = std::rc::Rc::new(RefCell::new(None));
        let (path, record) = (rig.path(BACKUP), seen.clone());
        *rig.after_remove.borrow_mut() = Some(Box::new(move || {
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            *record.borrow_mut() = Some((mode, fs::read_to_string(&path).unwrap()));
        }));

        rig.setup(&[Client::Claude], &rig.binary("new/skrills"), true)
            .unwrap();

        let (mode, body) = seen.borrow_mut().take().unwrap();
        assert_eq!(mode, 0o600);
        let body: Value = serde_json::from_str(&body).unwrap();
        assert_eq!(body["command"], json!(old));
        assert_eq!(body["env"]["KEEP"], "1");
        assert!(!rig.path(BACKUP).exists(), "left behind after success");
    }

    /// The file `remove` leaves cannot be written back, so the backup is the
    /// only copy and the error has to say where it is.
    #[test]
    fn a_failed_restore_names_the_backup_and_the_next_setup_uses_it() {
        let rig = Rig::new();
        rig.register(Client::Claude, &rig.binary("custom/skrills"));
        let config = rig.path(".claude.json");
        *rig.after_remove.borrow_mut() = Some(Box::new(move || {
            fs::write(&config, "{,}").unwrap();
        }));
        rig.refuse_add.set(true);
        let new = rig.binary("new/skrills");

        let error = rig.setup(&[Client::Claude], &new, true).unwrap_err();

        let error = format!("{error:#}");
        assert!(error.contains(BACKUP), "{error}");
        assert!(!error.contains("KEEP"), "{error}");
        assert!(rig.path(BACKUP).exists());

        *rig.after_remove.borrow_mut() = None;
        rig.refuse_add.set(false);
        rig.put(".claude.json", r#"{"mcpServers":{}}"#);
        rig.setup(&[Client::Claude], &new, false).unwrap();

        let entry = rig.registered(Client::Claude);
        assert_eq!(entry["command"], json!(new));
        assert_eq!(entry["env"]["KEEP"], "1");
        assert!(!rig.path(BACKUP).exists());
    }

    #[test]
    fn a_refused_claude_remove_leaves_the_entry_and_no_backup() {
        let rig = Rig::new();
        rig.register(Client::Claude, &rig.binary("custom/skrills"));
        let before = rig.read(".claude.json");
        rig.refuse_remove.set(true);

        let error = rig
            .setup(&[Client::Claude], &rig.binary("new/skrills"), true)
            .unwrap_err();

        assert!(format!("{error:#}").contains("left unchanged"), "{error:#}");
        assert_eq!(rig.read(".claude.json"), before);
        assert!(!rig.path(BACKUP).exists());
        assert_eq!(rig.calls.borrow().len(), 1, "{:?}", rig.calls.borrow());
    }

    #[test]
    fn uninstall_deletes_a_leftover_claude_backup() {
        let rig = Rig::new();
        rig.put(BACKUP, r#"{"command":"/old/skrills","env":{"TOKEN":"s"}}"#);

        rig.uninstall(&[Client::Claude]).unwrap();

        assert!(!rig.path(BACKUP).exists());
    }

    /// The universal sync's own failure counts like a client's.
    #[test]
    fn a_failed_universal_sync_fails_the_setup() {
        let rig = Rig::new();
        rig.put(
            ".claude/skills/demo/SKILL.md",
            "---\nname: demo\ndescription: d\n---\nbody\n",
        );
        // A file where the skills directory has to go.
        rig.put(".agents", "in the way");
        let config = SetupConfig {
            universal: true,
            ..rig.config(&[Client::Cursor], &rig.path("bin"))
        };

        let error = run_setup_with(&config, &rig.binary("new/skrills"), &|a, i| {
            rig.claude(a, i)
        })
        .unwrap_err();

        assert!(format!("{error:#}").contains("universal"), "{error:#}");
        assert!(rig.registered(Client::Cursor).is_object());
    }
}

/// Forms of `mcp_servers.skrills` the TOML allows but a line search misses.
#[cfg(test)]
mod codex_config_forms {
    use super::*;

    const FORMS: [&str; 5] = [
        "[mcp_servers.\"skrills\"]\ncommand = \"/old/skrills\" # mine\nargs = [\"serve\"]\n\n[other]\nkey = 1 # kept\n",
        "[ mcp_servers . skrills ] # why\ncommand = \"/old/skrills\"\n\n[mcp_servers.skrills.env]\nA = \"1\"\n\n[other]\nkey = 1 # kept\n",
        "[mcp_servers]\nskrills = { command = \"/old/skrills\" }\n\n[other]\nkey = 1 # kept\n",
        "mcp_servers.skrills.command = \"/old/skrills\"\n\n[other]\nkey = 1 # kept\n",
        "[mcp_servers.skrills]\ncommand = \"/old/skrills\"\n\n[other]\nkey = 1 # kept\n\n[mcp_servers.skrills.env]\nA = \"1\"\n",
    ];

    fn config(content: &str) -> (TempDir, PathBuf) {
        let temp = create_test_home().unwrap();
        let path = temp.path().join("config.toml");
        fs::write(&path, content).unwrap();
        (temp, path)
    }

    fn command(text: &str) -> Option<String> {
        let table: toml::Table = toml::from_str(text).unwrap();
        let entry = table.get("mcp_servers")?.get("skrills")?;
        Some(entry.get("command")?.as_str()?.to_string())
    }

    #[test]
    fn every_form_is_found_and_updated() {
        for form in FORMS {
            let (home, path) = config(form);

            register_codex_mcp(home.path(), Path::new("/new/skrills"), false).unwrap();
            let kept = fs::read_to_string(&path).unwrap();
            assert_eq!(command(&kept).as_deref(), Some("/old/skrills"), "{kept}");

            register_codex_mcp(home.path(), Path::new("/new/skrills"), true).unwrap();
            let text = fs::read_to_string(&path).unwrap();
            assert_eq!(command(&text).as_deref(), Some("/new/skrills"), "{text}");
            for comment in ["# mine", "# why", "# kept"] {
                assert_eq!(form.contains(comment), text.contains(comment), "{text}");
            }
        }
    }

    #[test]
    fn every_form_is_removed_whole() {
        for form in FORMS {
            let out = remove_codex_mcp_table(form).unwrap_or_else(|| panic!("not found: {form}"));
            let table: toml::Table = toml::from_str(&out).unwrap();
            let left = table.get("mcp_servers").and_then(|s| s.get("skrills"));
            assert_eq!(left, None, "{out}");
            assert!(out.contains("key = 1 # kept"), "{out}");
        }
    }

    /// A header inside a comment or a string is not a table.
    #[test]
    fn a_header_that_is_only_text_is_not_a_registration() {
        for text in [
            "# [mcp_servers.skrills]\n# command = \"x\"\n",
            "note = \"\"\"\n[mcp_servers.skrills]\n\"\"\"\n",
        ] {
            assert_eq!(remove_codex_mcp_table(text), None);
            let (home, path) = config(text);
            register_codex_mcp(home.path(), Path::new("/new/skrills"), false).unwrap();
            let out = fs::read_to_string(&path).unwrap();
            assert_eq!(command(&out).as_deref(), Some("/new/skrills"), "{out}");
            assert!(out.starts_with(text), "{out}");
        }
    }

    /// Appending `[mcp_servers.skrills]` to these makes the file invalid.
    #[test]
    fn a_server_joins_an_inline_or_dotted_parent() {
        for text in [
            "mcp_servers = { other = { command = \"o\" } }\n",
            "mcp_servers.other.command = \"o\"\n",
        ] {
            let (home, path) = config(text);
            register_codex_mcp(home.path(), Path::new("/new/skrills"), false).unwrap();
            let out = fs::read_to_string(&path).unwrap();
            assert_eq!(command(&out).as_deref(), Some("/new/skrills"), "{out}");
            assert!(out.contains("other"), "{out}");
        }
    }

    #[test]
    fn a_file_that_does_not_parse_is_left_alone() {
        let text = "[mcp_servers.skrills]\ncommand = \"/old/skrills\"\nTOKEN = \"hunter2\n";
        for replace in [false, true] {
            let (home, path) = config(text);
            let error = register_codex_mcp(home.path(), Path::new("/new/skrills"), replace)
                .expect_err("the config does not parse");
            let shown = format!("{error:#}");
            assert!(shown.contains("config.toml"), "{shown}");
            assert!(shown.contains("line 3: "), "{shown}");
            assert!(!shown.contains("hunter2"), "{shown}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn an_entry_that_is_not_a_table_is_refused() {
        let text = "[mcp_servers]\nskrills = \"nonsense\"\n";
        let (home, path) = config(text);

        let error = register_codex_mcp(home.path(), Path::new("/new/skrills"), true).unwrap_err();

        assert!(format!("{error:#}").contains("by hand"), "{error:#}");
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn a_missing_command_is_added() {
        let (home, path) = config("[mcp_servers.skrills]\nenv = { A = \"1\" }\n");

        register_codex_mcp(home.path(), Path::new("/new/skrills"), true).unwrap();

        let out = fs::read_to_string(&path).unwrap();
        assert_eq!(command(&out).as_deref(), Some("/new/skrills"), "{out}");
        assert!(out.contains("A = \"1\""), "{out}");
    }
}
