//! Interactive terminal UI for skill sync management.
//!
//! Provides a user-friendly interface to sync skills, commands,
//! and configurations between Claude and Codex.

use crate::commands::handle_mirror_command;
use anyhow::{anyhow, Result};
use inquire::Confirm;
use std::io::IsTerminal;

/// Asks what `mirror` should do about existing prompts and marketplace
/// content, then runs it: skills, agents, commands, MCP servers and
/// preferences go from Claude to Codex.
pub(crate) fn tui_flow() -> Result<()> {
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

    handle_mirror_command(false, skip_existing_commands, include_marketplace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use skrills_test_utils::{set_env_var, EnvVarGuard, TempHome};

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
        let err = tui_flow().expect_err("tui_flow must Err without a TTY");
        let msg = format!("{err}");
        assert!(
            msg.contains("TTY"),
            "error message should mention TTY, got: {msg}"
        );
    }

    /// A temp HOME with one Claude agent and one Claude skill, and nothing in
    /// the environment pointing the sync anywhere else.
    fn claude_home() -> (Vec<EnvVarGuard>, TempHome) {
        let home = TempHome::new();
        let guards = ["SKRILLS_MIRROR_SOURCE", "SKRILLS_SKILL_DIR"]
            .map(|key| set_env_var(key, None))
            .into();
        for (path, body) in [
            (".claude/agents/helper.md", "from claude\n"),
            (
                ".claude/skills/alpha/SKILL.md",
                "---\nname: alpha\ndescription: A\n---\nBody\n",
            ),
        ] {
            put(&home.path().join(path), body);
        }
        (guards, home)
    }

    fn put(path: &std::path::Path, body: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }

    /// The agent copy ran outside any snapshot, and the skills and the rest
    /// took one each, so a rollback undid only the last.
    #[test]
    fn one_rollback_undoes_the_whole_tui_sync() {
        let (_env, home) = claude_home();
        let agent = home.path().join(".codex/agents/agents/helper.md");
        put(&agent, "my codex edit\n");
        put(&home.path().join(".claude/commands/hi.md"), "# hi\n");

        handle_mirror_command(false, true, false).expect("sync");

        let root = home.path().join(".skrills/snapshots");
        assert_eq!(skrills_sync::snapshot::list(&root).unwrap().len(), 1);
        skrills_sync::snapshot::rollback(&root, None).unwrap();
        assert_eq!(std::fs::read_to_string(agent).unwrap(), "my codex edit\n");
        assert!(!home.path().join(".agents/skills/alpha/SKILL.md").exists());
    }

    #[test]
    fn a_failed_phase_is_an_error() {
        let (_env, home) = claude_home();
        put(
            &home.path().join(".claude.json"),
            r#"{"mcpServers":{"fixture":{"command":"echo"}}}"#,
        );
        put(
            &home.path().join(".codex/config.toml"),
            "this is = = not toml [",
        );

        let err = handle_mirror_command(false, true, false).expect_err("the MCP phase fails");

        assert!(err.to_string().contains("sync phase failed"), "{err}");
    }
}
