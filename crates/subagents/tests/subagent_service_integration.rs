//! Integration tests for the SubagentService
//!
//! These tests follow BDD/TDD principles to validate the complete workflow
//! of the subagent service including backend communication and state management.

use std::sync::Arc;
use tempfile::TempDir;
use uuid::Uuid;

use serde_json::json;
use skrills_discovery::{SkillRoot, SkillSource};
use skrills_subagents::registry::AgentRegistry;
use skrills_subagents::store::MemRunStore;
use skrills_subagents::{BackendKind, RunId, RunRecord, RunState, RunStore, SubagentService};
use skrills_test_utils::{env_guard, set_env_var, EnvVarGuard};

/// Test context for SubagentService tests.
///
/// Hermetic: HOME is a temp dir, the agent registry is empty and built from
/// that dir, API keys are cleared, and every CLI run goes to `cli_binary`, a
/// harmless program, never a real `claude` or `codex`. The env lock is held
/// for the context's lifetime.
struct TestContext {
    store: Arc<MemRunStore>,
    service: SubagentService,
    _vars: Vec<EnvVarGuard>,
    _lock: std::sync::MutexGuard<'static, ()>,
    _temp_dir: TempDir,
}

impl TestContext {
    /// Create a new test context with isolated storage
    fn new() -> anyhow::Result<Self> {
        Self::with_cli("true")
    }

    fn with_cli(cli_binary: &str) -> anyhow::Result<Self> {
        let lock = env_guard();
        let temp_dir = TempDir::new()?;
        let vars = vec![
            set_env_var("HOME", Some(temp_dir.path().to_str().unwrap())),
            set_env_var("SKRILLS_CLI_BINARY", Some(cli_binary)),
            set_env_var("SKRILLS_CODEX_API_KEY", None),
            set_env_var("SKRILLS_CLAUDE_API_KEY", None),
            set_env_var("SKRILLS_SUBAGENTS_EXECUTION_MODE", None),
            set_env_var("SKRILLS_SUBAGENTS_DEFAULT_BACKEND", None),
        ];
        let store = Arc::new(MemRunStore::new());
        let roots = vec![SkillRoot {
            root: temp_dir.path().join(".codex/agents"),
            source: SkillSource::Codex,
        }];
        let registry = Arc::new(AgentRegistry::discover_from_roots(&roots)?);
        let service =
            SubagentService::with_store_and_registry(store.clone(), BackendKind::Codex, registry)?;

        Ok(Self {
            store,
            service,
            _vars: vars,
            _lock: lock,
            _temp_dir: temp_dir,
        })
    }

    /// Calls `run-subagent` and returns the finished run's record.
    async fn run(&self, args: serde_json::Value) -> RunRecord {
        let result = self
            .service
            .handle_call("run-subagent", args.as_object())
            .await
            .expect("run-subagent");
        let run_id = result.structured_content.as_ref().unwrap()["run_id"]
            .as_str()
            .unwrap()
            .to_string();
        let run_id = RunId(Uuid::parse_str(&run_id).unwrap());
        self.store.run(run_id).await.unwrap().unwrap()
    }
}

#[cfg(test)]
mod subagent_service_tests {
    use super::*;

    #[tokio::test]
    async fn test_create_and_execute_run() {
        /*
        GIVEN a SubagentService whose CLI is `echo`
        WHEN run-subagent is called
        THEN the run executes and its output is the completion
        */
        let ctx = TestContext::with_cli("echo").unwrap();

        let run = ctx
            .run(json!({"prompt": "Test prompt for subagent execution"}))
            .await;

        assert_eq!(run.status.state, RunState::Succeeded, "{:?}", run.status);
        assert_eq!(run.request.prompt, "Test prompt for subagent execution");
        let completion = run
            .events
            .iter()
            .find(|e| e.kind == "completion")
            .and_then(|e| e.data.as_ref())
            .and_then(|d| d.get("text"))
            .and_then(|t| t.as_str())
            .expect("completion event");
        assert!(
            completion.contains("Test prompt for subagent execution"),
            "{completion}"
        );
    }

    #[tokio::test]
    async fn test_run_failure_handling() {
        /*
        GIVEN a SubagentService whose CLI exits non-zero
        WHEN run-subagent is called
        THEN the run is marked failed with the exit code
        */
        let ctx = TestContext::with_cli("false").unwrap();

        let run = ctx.run(json!({"prompt": "This will fail"})).await;

        assert_eq!(run.status.state, RunState::Failed);
        let message = run.status.message.unwrap_or_default();
        assert!(message.contains("exited with code"), "{message}");
        assert!(run.events.iter().any(|e| e.kind == "error"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn test_run_timeout_handling() {
        /*
        GIVEN a run whose CLI hangs
        WHEN its timeout_ms passes
        THEN the run fails with a timeout and the call returns promptly
        */
        let ctx = TestContext::with_cli("/bin/sh").unwrap();
        let script = ctx._temp_dir.path().join("hang.sh");
        std::fs::write(&script, "exec sleep 30\n").unwrap();

        let started = std::time::Instant::now();
        let run = ctx
            .run(json!({"prompt": script.to_str().unwrap(), "timeout_ms": 200}))
            .await;

        assert_eq!(run.status.state, RunState::Failed);
        let message = run.status.message.unwrap_or_default();
        assert!(message.contains("timed out"), "{message}");
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }

    #[tokio::test]
    async fn test_service_tool_handling() {
        /*
        GIVEN the SubagentService
        WHEN calling service methods through the tool interface
        THEN they should execute correctly
        */
        let ctx = TestContext::new().unwrap();

        // Test running a subagent through the service
        let args = json!({
            "prompt": "Test prompt",
            "backend": "codex"
        });

        let result = ctx
            .service
            .handle_call("run-subagent", Some(args.as_object().unwrap()))
            .await
            .unwrap();
        assert!(!result.content.is_empty());

        // SKRILLS_CLI_BINARY outranks the backend argument, so the harmless
        // `true` ran as an untyped CLI and finished.
        let structured = result.structured_content.expect("structured content");
        let run_id = RunId(Uuid::parse_str(structured["run_id"].as_str().unwrap()).unwrap());
        let run = ctx.store.run(run_id).await.unwrap().expect("run in store");
        assert_eq!(run.request.backend, BackendKind::Other("cli".into()));
        assert_eq!(run.status.state, RunState::Succeeded, "{:?}", run.status);
    }
}
