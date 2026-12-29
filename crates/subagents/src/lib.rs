//! Subagent MCP integration for the skrills server.
//!
//! Exposes tools to list and run subagents across backends (e.g., OpenAI Chat Completions, the Anthropic Messages API, and the `claude`/`codex` CLIs).
//! Integrated into `skrills-server` via the `subagents` feature flag.

#![deny(unsafe_code)]

pub mod backend;
mod cli_detection;
pub mod launch;
pub mod registry;
pub mod service;
pub mod settings;
pub mod store;
pub mod tool_schemas;

#[cfg(all(test, unix))]
mod test_support {
    /// Writes an executable script to be exec'd by a test.
    ///
    /// Another process does the writing: a file this one held open for
    /// writing can be inherited by a child another test thread forks at that
    /// moment, and exec'ing it then fails with "Text file busy" (ETXTBSY).
    pub(crate) fn write_executable(path: &std::path::Path, body: &str) {
        let status = std::process::Command::new("/bin/sh")
            .args(["-c", "printf %s \"$2\" > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(path)
            .arg(body)
            .status()
            .unwrap();
        assert!(status.success(), "writing {}", path.display());
    }

    /// Runs `body` holding the environment lock, with every variable the HTTP
    /// adapters read when they are built unset.
    pub(crate) fn without_adapter_env<T>(body: impl FnOnce() -> T) -> T {
        let _lock = skrills_test_utils::env_guard();
        let _unset = [
            "SKRILLS_CODEX_API_KEY",
            "SKRILLS_CODEX_BASE_URL",
            "SKRILLS_CODEX_MODEL",
            "SKRILLS_CODEX_TIMEOUT_MS",
            "SKRILLS_CLAUDE_API_KEY",
            "SKRILLS_CLAUDE_BASE_URL",
            "SKRILLS_CLAUDE_MODEL",
            "SKRILLS_CLAUDE_TIMEOUT_MS",
            "SKRILLS_CLAUDE_MAX_TOKENS",
        ]
        .map(|name| skrills_test_utils::set_env_var(name, None));
        body()
    }
}

pub use registry::{AgentRegistry, CachedAgent};
pub use service::SubagentService;
pub use store::{
    BackendKind, RunEvent, RunId, RunOwner, RunRecord, RunRequest, RunState, RunStatus, RunStore,
};
