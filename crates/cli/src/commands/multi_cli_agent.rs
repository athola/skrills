//! Handler for the `multi-cli-agent` command.
//!
//! Routes agent execution across available CLI backends (Claude, Codex)
//! with automatic fallback when the primary backend is unavailable.

use super::agent::{
    agent_timeout, codex_args, codex_sandbox, run_agent_cli, run_with_codex, AgentPath,
};
use crate::cli::AgentBackend;
use anyhow::{anyhow, Result};
use skrills_discovery::{collect_agents, merge_extra_dirs, resolve_agent};
use skrills_subagents::launch::{claude_print_args, display_command, CodexSandbox};
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

/// Whether `bin` names an executable file in one of the `$PATH` directories.
///
/// Searched in-process rather than by spawning `which`, which is not installed
/// everywhere and turned its own absence into "backend unavailable".
pub(crate) fn is_available(bin: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| is_executable(&dir.join(bin)))
}

#[cfg(unix)]
fn is_executable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &std::path::Path) -> bool {
    path.is_file() || path.with_extension("exe").is_file()
}

/// The arguments the Claude CLI is run with for the agent at `agent_path`.
fn claude_args(agent_path: &AgentPath) -> Vec<String> {
    claude_print_args(&agent_path.prompt())
}

/// The command line `backend` runs, for `--dry-run`: the Codex sandbox
/// flags versus Claude's `--print` are the part worth seeing.
pub(super) fn dry_run_command(
    backend: AgentBackend,
    bin: &str,
    agent_path: &AgentPath,
    sandbox: CodexSandbox,
) -> String {
    let args = match backend {
        AgentBackend::Claude => claude_args(agent_path),
        AgentBackend::Codex => codex_args(agent_path, sandbox),
        AgentBackend::Auto => unreachable!("select_backend never returns Auto as a backend"),
    };
    display_command(bin, &args)
}

/// `--dangerously-bypass-sandbox` is a Codex flag. Running Claude instead
/// would drop it without a word, so that combination is refused.
fn check_bypass_backend(backend: AgentBackend, sandbox: CodexSandbox) -> Result<()> {
    if sandbox == CodexSandbox::Bypass && backend != AgentBackend::Codex {
        return Err(anyhow!(
            "--dangerously-bypass-sandbox applies only to the Codex backend, \
             but '{}' was selected; pass --backend codex",
            backend.as_str()
        ));
    }
    Ok(())
}

/// Launch an agent via the Claude CLI.
fn run_with_claude(bin: &str, agent_path: &AgentPath, timeout: Option<Duration>) -> Result<()> {
    let mut cmd = Command::new(bin);
    cmd.args(claude_args(agent_path));
    run_agent_cli(cmd, "claude", timeout)
}

/// The backends `--backend auto` tries, in order.
const AUTO_BACKENDS: [AgentBackend; 2] = [AgentBackend::Claude, AgentBackend::Codex];

/// Picks the backend to run, given whether a binary is on the `$PATH`.
///
/// `--backend auto` takes the first available backend in priority order. An
/// explicit `--backend` is honoured or refused: falling back from `claude`,
/// chosen for its permission prompts, to a Codex run is not a substitution
/// to make behind a warning.
fn select_backend(
    requested: AgentBackend,
    is_available: impl Fn(&str) -> bool,
) -> Result<AgentBackend> {
    if requested != AgentBackend::Auto {
        let name = requested.as_str();
        if is_available(name) {
            return Ok(requested);
        }
        return Err(anyhow!(
            "requested backend '{name}' is not available (looked for: {name}); \
             install it or pass --backend auto"
        ));
    }
    AUTO_BACKENDS
        .into_iter()
        .find(|backend| is_available(backend.as_str()))
        .ok_or_else(|| {
            anyhow!(
                "no CLI backend available (tried: {})",
                AUTO_BACKENDS.map(AgentBackend::as_str).join(", ")
            )
        })
}

/// Run an agent on the requested CLI backend, or the first available one
/// under `--backend auto`.
pub(crate) fn handle_multi_cli_agent_command(
    agent_spec: String,
    backend: AgentBackend,
    skill_dirs: Vec<PathBuf>,
    dry_run: bool,
    dangerously_bypass_sandbox: bool,
    timeout_secs: u64,
) -> Result<()> {
    let agents = collect_agents(&merge_extra_dirs(&skill_dirs))?;
    let agent = resolve_agent(&agent_spec, &agents)?;
    let agent_path = AgentPath::new(&agent.path)?;

    println!(
        "Agent: {} (source: {}, path: {})",
        agent.name,
        agent.source.label(),
        agent_path.as_str()
    );

    let backend_kind = select_backend(backend, is_available)?;
    let bin = backend_kind.as_str();
    let sandbox = codex_sandbox(dangerously_bypass_sandbox);
    check_bypass_backend(backend_kind, sandbox)?;

    println!("Backend: {bin} ({bin})");

    if dry_run {
        println!("Agent path: {}", agent_path.as_str());
        println!(
            "Would run: {}",
            dry_run_command(backend_kind, bin, &agent_path, sandbox)
        );
        return Ok(());
    }

    let timeout = agent_timeout(timeout_secs);
    match backend_kind {
        AgentBackend::Claude => run_with_claude(bin, &agent_path, timeout),
        AgentBackend::Codex => run_with_codex(bin, &agent_path, sandbox, timeout),
        AgentBackend::Auto => unreachable!("select_backend never returns Auto as a backend"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_available_returns_false_for_nonexistent() {
        assert!(!is_available("absolutely-nonexistent-binary-12345"));
    }

    #[cfg(unix)]
    #[test]
    fn is_available_returns_true_for_sh() {
        assert!(is_available("sh"));
    }

    fn only<'a>(present: &'a [&'a str]) -> impl Fn(&str) -> bool + 'a {
        move |bin| present.contains(&bin)
    }

    /// SA-48: `--backend claude` with Claude missing ran Codex without
    /// sandbox or approvals after a warning.
    #[test]
    fn an_explicit_backend_that_is_missing_is_refused_not_replaced() {
        let err = select_backend(AgentBackend::Claude, only(&["codex"]))
            .unwrap_err()
            .to_string();

        assert!(err.contains("'claude' is not available"), "{err}");
    }

    #[test]
    fn an_explicit_backend_that_is_present_is_used() {
        let kind = select_backend(AgentBackend::Codex, only(&["claude", "codex"])).unwrap();
        assert_eq!(kind, AgentBackend::Codex);
    }

    #[test]
    fn auto_prefers_claude_and_falls_back_to_codex() {
        for (present, expected) in [
            (&["codex", "claude"][..], AgentBackend::Claude),
            (&["codex"], AgentBackend::Codex),
        ] {
            let kind = select_backend(AgentBackend::Auto, only(present)).unwrap();
            assert_eq!(kind, expected);
        }
    }

    #[test]
    fn auto_with_nothing_installed_is_an_error() {
        assert!(select_backend(AgentBackend::Auto, only(&[])).is_err());
    }

    #[test]
    fn dry_run_shows_each_backends_full_command() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agent.md");
        std::fs::write(&file, "x").unwrap();
        let path = AgentPath::new(&file).unwrap();

        let codex = dry_run_command(
            AgentBackend::Codex,
            "codex",
            &path,
            CodexSandbox::WorkspaceWrite,
        );
        let claude = dry_run_command(
            AgentBackend::Claude,
            "claude",
            &path,
            CodexSandbox::WorkspaceWrite,
        );

        // Rewritten for M453: this pinned `codex --yolo exec --timeout_ms`;
        // the default is now a sandboxed run, and Codex has no timeout flag.
        assert!(
            codex.starts_with("codex exec --sandbox workspace-write \""),
            "{codex}"
        );
        assert!(
            !codex.contains("--yolo") && !codex.contains("timeout"),
            "{codex}"
        );
        assert!(claude.starts_with("claude --print \""), "{claude}");
    }

    #[test]
    fn dry_run_shows_the_bypass_only_when_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("agent.md");
        std::fs::write(&file, "x").unwrap();
        let path = AgentPath::new(&file).unwrap();

        let codex = dry_run_command(AgentBackend::Codex, "codex", &path, CodexSandbox::Bypass);

        assert!(
            codex.starts_with("codex exec --dangerously-bypass-approvals-and-sandbox \""),
            "{codex}"
        );
    }

    #[test]
    fn bypass_with_the_claude_backend_is_refused() {
        let err = check_bypass_backend(AgentBackend::Claude, CodexSandbox::Bypass)
            .unwrap_err()
            .to_string();
        assert!(err.contains("--backend codex"), "{err}");
        assert!(check_bypass_backend(AgentBackend::Codex, CodexSandbox::Bypass).is_ok());
        assert!(check_bypass_backend(AgentBackend::Claude, CodexSandbox::WorkspaceWrite).is_ok());
    }
}
