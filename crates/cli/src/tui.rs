//! Interactive terminal UI for skill sync management.
//!
//! Provides a user-friendly interface to sync skills, commands,
//! and configurations between Claude and Codex.

use anyhow::{anyhow, bail, Result};
use inquire::Confirm;
use skrills_state::home_dir;
use std::io::IsTerminal;
use std::path::PathBuf;

use skrills_sync::{create_source_adapter, CodexAdapter, Platform, SyncOrchestrator, SyncParams};
use skrills_sync::{mirror_source_root, sync_agents_only_from_claude};

/// Runs an interactive TUI for sync management.
///
/// Users can sync skills, commands, MCP servers, and preferences
/// from Claude to Codex.
pub(crate) fn tui_flow(_extra_dirs: &[PathBuf]) -> Result<()> {
    if !std::io::stdout().is_terminal() {
        return Err(anyhow!("TUI requires a TTY"));
    }

    if !Confirm::new("Run claude → codex sync? (skills, agents, commands, prefs)")
        .with_default(true)
        .prompt()?
    {
        println!("Sync cancelled.");
        return Ok(());
    }

    let skip_existing_commands =
        Confirm::new("Keep existing prompts under ~/.codex/prompts (skip overwrites)?")
            .with_default(true)
            .prompt()?;

    let include_marketplace = Confirm::new("Include marketplace content (uninstalled plugins)?")
        .with_default(false)
        .prompt()?;

    mirror_to_codex(skip_existing_commands, include_marketplace)
}

/// The sync the answers above ask for.
fn mirror_to_codex(skip_existing_commands: bool, include_marketplace: bool) -> Result<()> {
    let home = home_dir()?;
    // The agent copy, the skills and the orchestrator below are one sync; a
    // shared session makes one rollback undo all of it.
    let _snapshot = skrills_sync::snapshot::begin_default();
    let agent_report = sync_agents_only_from_claude(
        &mirror_source_root(&home),
        &home.join(".codex/agents"),
        include_marketplace,
    )?;
    crate::commands::print_agent_warnings(&agent_report);
    let codex_report = skrills_sync::sync_claude_skills_to_codex(
        &mirror_source_root(&home),
        &home,
        include_marketplace,
        false,
    )?;
    crate::commands::print_skill_warnings(&codex_report);

    // Mirror commands/prefs/MCP
    let params = SyncParams {
        sync_skills: false,
        sync_commands: true,
        skip_existing_commands,
        sync_mcp_servers: true,
        sync_preferences: true,
        include_marketplace,
        exclude_plugins: skrills_sync::excluded_plugins(),
        ..Default::default()
    };
    let source = create_source_adapter(Platform::Claude, &params)?;
    let orch = SyncOrchestrator::new(source, CodexAdapter::new()?)
        .with_default_snapshots()
        .with_default_sync_state();
    let sync_report = orch.sync(&params)?;
    // A failed phase only shows in the report.
    if !codex_report.success {
        bail!("the skill sync to Codex failed; see the warnings above");
    }
    if !sync_report.success {
        bail!("a sync phase failed:\n{}", sync_report.summary);
    }

    println!(
        "Sync complete:\n  Agents: copied {}, skipped {}\n  Skills (codex): copied {}, skipped {}\n  Commands: written {}, skipped {}{}\n  Prefs: {}  MCP: {}",
        agent_report.copied,
        agent_report.skipped,
        codex_report.skills.written,
        codex_report.skills.skipped.len(),
        sync_report.commands.written,
        sync_report.commands.skipped.len(),
        if skip_existing_commands && !sync_report.commands.skipped.is_empty() {
            format!(
                " (kept existing: {})",
                sync_report
                    .commands
                    .skipped
                    .iter()
                    .map(|r| r.description())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            String::new()
        },
        sync_report.preferences.written,
        sync_report.mcp_servers.written,
    );

    // Show MCP servers with tool filtering info if any were synced
    if sync_report.mcp_servers.written > 0 {
        use skrills_sync::adapters::traits::AgentAdapter;
        if let Ok(target_adapter) = CodexAdapter::new() {
            if let Ok(servers) = target_adapter.read_mcp_servers() {
                let filtered: Vec<_> = servers
                    .values()
                    .filter(|s| !s.allowed_tools.is_empty() || !s.disabled_tools.is_empty())
                    .collect();
                if !filtered.is_empty() {
                    println!("  MCP tool filters:");
                    for s in filtered {
                        let mut info = format!("    {}", s.name);
                        if !s.allowed_tools.is_empty() {
                            info.push_str(&format!(" allow:[{}]", s.allowed_tools.join(",")));
                        }
                        if !s.disabled_tools.is_empty() {
                            info.push_str(&format!(" deny:[{}]", s.disabled_tools.join(",")));
                        }
                        println!("{info}");
                    }
                }
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `cargo test` runs without an attached TTY, so stdout is a pipe.
    /// Under that condition `tui_flow` must short-circuit with the
    /// canonical "TUI requires a TTY" error rather than calling into
    /// `inquire`, which would crash on the closed stdin. The mirror
    /// guard for `Commands::Dashboard` is in `app/dispatcher.rs`
    /// and is exercised end-to-end by `make dogfood-dashboard`.
    #[test]
    fn tui_flow_refuses_when_stdout_is_not_a_tty() {
        assert!(
            !std::io::stdout().is_terminal(),
            "test precondition: cargo test should run without a TTY"
        );
        let err = tui_flow(&[]).expect_err("tui_flow must Err without a TTY");
        let msg = format!("{err}");
        assert!(
            msg.contains("TTY"),
            "error message should mention TTY, got: {msg}"
        );
    }

    /// A temp HOME with one Claude agent and one Claude skill, and nothing in
    /// the environment pointing the sync anywhere else.
    fn claude_home() -> (tempfile::TempDir, Vec<skrills_test_utils::EnvVarGuard>) {
        let home = tempfile::tempdir().unwrap();
        let mut guards: Vec<_> = [
            "XDG_CONFIG_HOME",
            "CODEX_HOME",
            "CLAUDE_CONFIG_DIR",
            "COPILOT_HOME",
            "SKRILLS_MIRROR_SOURCE",
        ]
        .into_iter()
        .map(|key| skrills_test_utils::set_env_var(key, None))
        .collect();
        guards.push(skrills_test_utils::set_env_var(
            "HOME",
            Some(home.path().to_str().unwrap()),
        ));
        for (path, body) in [
            (".claude/agents/helper.md", "from claude\n"),
            (
                ".claude/skills/alpha/SKILL.md",
                "---\nname: alpha\ndescription: A\n---\nBody\n",
            ),
        ] {
            put(&home.path().join(path), body);
        }
        (home, guards)
    }

    fn put(path: &std::path::Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// The agent copy ran outside any snapshot, and the skills and the rest
    /// took one each, so a rollback undid only the last.
    #[test]
    fn one_rollback_undoes_the_whole_tui_sync() {
        let _g = skrills_test_utils::env_guard();
        let (home, _home) = claude_home();
        let agent = home.path().join(".codex/agents/agents/helper.md");
        put(&agent, "my codex edit\n");
        put(&home.path().join(".claude/commands/hi.md"), "# hi\n");

        mirror_to_codex(true, false).expect("sync");

        let root = home.path().join(".skrills/snapshots");
        assert_eq!(skrills_sync::snapshot::list(&root).unwrap().len(), 1);
        skrills_sync::snapshot::rollback(&root, None).unwrap();
        assert_eq!(std::fs::read_to_string(agent).unwrap(), "my codex edit\n");
        assert!(!home.path().join(".agents/skills/alpha/SKILL.md").exists());
    }

    #[test]
    fn a_failed_phase_is_an_error() {
        let _g = skrills_test_utils::env_guard();
        let (home, _home) = claude_home();
        put(
            &home.path().join(".claude.json"),
            r#"{"mcpServers":{"fixture":{"command":"echo"}}}"#,
        );
        put(
            &home.path().join(".codex/config.toml"),
            "this is = = not toml [",
        );

        let err = mirror_to_codex(true, false).expect_err("the MCP phase fails");

        assert!(err.to_string().contains("sync phase failed"), "{err}");
    }
}
