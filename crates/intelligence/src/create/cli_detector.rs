//! Detect which CLI environment is currently active.

use std::env;

/// Detected CLI environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CliEnvironment {
    /// Running under Claude Code CLI.
    ClaudeCode,
    /// Running under Codex CLI.
    CodexCli,
    /// Unknown environment.
    #[default]
    Unknown,
}

impl std::fmt::Display for CliEnvironment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClaudeCode => write!(f, "claude"),
            Self::CodexCli => write!(f, "codex"),
            Self::Unknown => write!(f, "unknown"),
        }
    }
}

/// Detect which CLI environment is currently active.
pub fn detect_cli_environment() -> CliEnvironment {
    // Honor explicit skrills client selection first.
    if let Ok(client) = env::var("SKRILLS_CLIENT") {
        if client.eq_ignore_ascii_case("claude") {
            return CliEnvironment::ClaudeCode;
        }
        if client.eq_ignore_ascii_case("codex") {
            return CliEnvironment::CodexCli;
        }
        // Other clients (cursor, copilot) have no skill-generation CLI here.
        tracing::debug!(
            client,
            "SKRILLS_CLIENT names no CLI with skill generation; detecting from the environment"
        );
    }

    // Check Claude Code environment variables
    if env::var("CLAUDE_CODE_SESSION").is_ok()
        || env::var("CLAUDE_CLI").is_ok()
        || env::var("__CLAUDE_MCP_SERVER").is_ok()
        || env::var("CLAUDE_CODE_ENTRYPOINT").is_ok()
    {
        return CliEnvironment::ClaudeCode;
    }

    // Check Codex CLI environment variables. CODEX_HOME is not one: users
    // export it from their shell profile, so it says nothing about what is
    // running now.
    if env::var("CODEX_CLI").is_ok() || env::var("CODEX_SESSION_ID").is_ok() {
        return CliEnvironment::CodexCli;
    }

    // Check skrills configuration (low priority; API backend may differ from CLI)
    if let Ok(backend) = env::var("SKRILLS_SUBAGENTS_DEFAULT_BACKEND") {
        match backend.to_lowercase().as_str() {
            "claude" => return CliEnvironment::ClaudeCode,
            "codex" => return CliEnvironment::CodexCli,
            _ => {}
        }
    }

    // Try to detect from the parent process (Linux)
    #[cfg(target_os = "linux")]
    {
        if let Some(cmdline) = parent_cmdline() {
            return classify_parent_cmdline(&cmdline);
        }
    }

    CliEnvironment::Unknown
}

/// The parent process's raw `/proc/<ppid>/cmdline` (NUL-separated argv).
#[cfg(target_os = "linux")]
fn parent_cmdline() -> Option<String> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let ppid = status
        .lines()
        .find_map(|line| line.strip_prefix("PPid:"))?
        .trim();
    std::fs::read_to_string(format!("/proc/{ppid}/cmdline")).ok()
}

/// Classify a parent process by the basename of its argv[0].
///
/// Substring matching on our own command line misfired: `skrills sync --from
/// codex` read as Codex, and any binary under `/home/claude/` read as Claude.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn classify_parent_cmdline(cmdline: &str) -> CliEnvironment {
    let argv0 = cmdline.split('\0').next().unwrap_or_default();
    let name = std::path::Path::new(argv0)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if name.eq_ignore_ascii_case("claude") {
        CliEnvironment::ClaudeCode
    } else if name.eq_ignore_ascii_case("codex") {
        CliEnvironment::CodexCli
    } else {
        CliEnvironment::Unknown
    }
}

/// Get the appropriate CLI binary for the environment.
pub fn get_cli_binary(env: CliEnvironment) -> &'static str {
    match env {
        CliEnvironment::ClaudeCode => "claude",
        CliEnvironment::CodexCli => "codex",
        CliEnvironment::Unknown => "claude", // Default to claude
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_support::{env_guard, set_env_var};

    #[test]
    fn test_default_environment() {
        let _g = env_guard();
        let _client = set_env_var("SKRILLS_CLIENT", Some("codex"));
        assert_eq!(detect_cli_environment(), CliEnvironment::CodexCli);
        assert_eq!(detect_cli_environment().to_string(), "codex");

        let _client = set_env_var("SKRILLS_CLIENT", Some("CLAUDE"));
        assert_eq!(detect_cli_environment(), CliEnvironment::ClaudeCode);
    }

    /// IN-24: only argv[0]'s basename decides; arguments and directories that
    /// merely contain the words do not.
    #[test]
    fn classify_parent_cmdline_uses_argv0_basename() {
        assert_eq!(
            classify_parent_cmdline("/usr/bin/skrills\0sync\0--from\0codex\0"),
            CliEnvironment::Unknown
        );
        assert_eq!(
            classify_parent_cmdline("/home/claude/bin/skrills\0serve\0"),
            CliEnvironment::Unknown
        );
        assert_eq!(
            classify_parent_cmdline("/usr/local/bin/claude\0--resume\0"),
            CliEnvironment::ClaudeCode
        );
        assert_eq!(classify_parent_cmdline("codex\0"), CliEnvironment::CodexCli);
        assert_eq!(classify_parent_cmdline(""), CliEnvironment::Unknown);
    }

    #[test]
    fn test_get_cli_binary() {
        assert_eq!(get_cli_binary(CliEnvironment::ClaudeCode), "claude");
        assert_eq!(get_cli_binary(CliEnvironment::CodexCli), "codex");
        assert_eq!(get_cli_binary(CliEnvironment::Unknown), "claude");
    }

    #[test]
    fn codex_home_alone_does_not_mean_codex_is_running() {
        let _g = env_guard();
        let _client = set_env_var("SKRILLS_CLIENT", None);
        let _vars: Vec<_> = [
            "CLAUDE_CODE_SESSION",
            "CLAUDE_CLI",
            "__CLAUDE_MCP_SERVER",
            "CLAUDE_CODE_ENTRYPOINT",
            "CODEX_CLI",
            "CODEX_SESSION_ID",
            "SKRILLS_SUBAGENTS_DEFAULT_BACKEND",
        ]
        .into_iter()
        .map(|k| set_env_var(k, None))
        .collect();
        let _home = set_env_var("CODEX_HOME", Some("/home/u/.codex"));
        assert_ne!(detect_cli_environment(), CliEnvironment::CodexCli);
    }
}
