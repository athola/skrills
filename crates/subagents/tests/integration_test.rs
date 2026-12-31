//! Integration tests for the subagents feature.
//!
//! These tests verify the full workflow of the subagent system including:
//! - Discovery of agent files from standard locations
//! - Smart routing based on agent capabilities (tools vs. no tools)
//! - Event streaming with incremental fetching
//! - Error handling for invalid inputs
//!
//! Tests use tempdir for isolated test environments and mock CLI execution
//! using simple shell commands instead of real Codex/Claude CLIs.

use std::fs;
use std::sync::Arc;

use serde_json::json;
use tempfile::TempDir;

use skrills_discovery::{SkillRoot, SkillSource};
use skrills_subagents::registry::AgentRegistry;
use skrills_subagents::store::{BackendKind, MemRunStore, RunEvent, RunRequest};
use skrills_subagents::{RunStore, SubagentService};
use skrills_test_utils::{env_guard, set_env_var, EnvVarGuard};

/// Process environment for a test that may start runs.
///
/// Every CLI run goes to `true`, so a real `claude` or `codex` is never
/// spawned; API keys are cleared so an API-mode run fails fast rather than
/// calling a real endpoint; HOME points at the fixture's temp dir so the
/// developer's subagent config is not read. The env lock is held for the
/// fixture's lifetime and released after the variables are restored.
struct HarmlessEnv {
    _vars: Vec<EnvVarGuard>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl HarmlessEnv {
    fn new(home: &std::path::Path) -> Self {
        let lock = env_guard();
        let vars = vec![
            set_env_var("HOME", Some(home.to_str().unwrap())),
            set_env_var("SKRILLS_CLI_BINARY", Some("true")),
            set_env_var("SKRILLS_CODEX_API_KEY", None),
            set_env_var("SKRILLS_CLAUDE_API_KEY", None),
            set_env_var("SKRILLS_SUBAGENTS_EXECUTION_MODE", None),
            set_env_var("SKRILLS_SUBAGENTS_DEFAULT_BACKEND", None),
        ];
        Self {
            _vars: vars,
            _lock: lock,
        }
    }
}

/// Test fixture for creating isolated test environments with agent files.
struct IntegrationTestFixture {
    store: Arc<MemRunStore>,
    registry: Arc<AgentRegistry>,
    // Dropped before the temp dir it points HOME at.
    _env: HarmlessEnv,
    _temp_dir: TempDir,
}

impl IntegrationTestFixture {
    /// Create a new test fixture with an empty home directory.
    fn new() -> anyhow::Result<Self> {
        let temp_dir = TempDir::new()?;
        let store = Arc::new(MemRunStore::new());

        // Create empty agent roots
        let roots = vec![SkillRoot {
            root: temp_dir.path().join(".codex/agents"),
            source: SkillSource::Codex,
        }];

        let registry = Arc::new(AgentRegistry::discover_from_roots(&roots)?);

        Ok(Self {
            store,
            registry,
            _env: HarmlessEnv::new(temp_dir.path()),
            _temp_dir: temp_dir,
        })
    }

    /// Create a test fixture with predefined agent files.
    fn with_agents(agents: &[(&str, &str)]) -> anyhow::Result<Self> {
        let temp_dir = TempDir::new()?;
        let store = Arc::new(MemRunStore::new());

        // Create agent directory
        let agents_dir = temp_dir.path().join(".codex/agents");
        fs::create_dir_all(&agents_dir)?;

        // Write agent files
        for (name, content) in agents {
            fs::write(agents_dir.join(name), content)?;
        }

        // Discover agents from the temp directory
        let roots = vec![SkillRoot {
            root: agents_dir,
            source: SkillSource::Codex,
        }];

        let registry = Arc::new(AgentRegistry::discover_from_roots(&roots)?);

        Ok(Self {
            store,
            registry,
            _env: HarmlessEnv::new(temp_dir.path()),
            _temp_dir: temp_dir,
        })
    }

    /// Create a SubagentService using this fixture's store and registry.
    fn create_service(&self) -> anyhow::Result<SubagentService> {
        SubagentService::with_store_and_registry(
            self.store.clone(),
            BackendKind::Codex,
            self.registry.clone(),
        )
    }
}

// ============================================================================
// Module: Full Workflow Integration Tests
// ============================================================================

mod full_workflow_tests {
    use super::*;

    #[tokio::test]
    async fn test_complete_workflow_discovery_list_run_events() {
        /*
        GIVEN a test environment with multiple agent files
        WHEN we discover agents, list them, run one, and get events
        THEN the complete workflow should succeed with proper data flow
        */

        // Setup: Create agents with different configurations
        let fixture = IntegrationTestFixture::with_agents(&[
            (
                "research-agent.md",
                r#"---
name: research-agent
description: Researches topics
model: claude
---

You are a research agent."#,
            ),
            (
                "code-agent.md",
                r#"---
name: code-agent
description: Writes code
tools: Read, Bash, Glob
model: sonnet
---

You are a code agent with tool access."#,
            ),
        ])
        .unwrap();

        let service = fixture.create_service().unwrap();

        // Step 1: List agents
        let list_result = service.handle_call("list-agents", None).await.unwrap();
        let agents = list_result
            .structured_content
            .as_ref()
            .and_then(|v| v.get("agents"))
            .and_then(|v| v.as_array())
            .expect("should have agents array");

        assert_eq!(agents.len(), 2, "should discover 2 agents");

        // Verify agent data is complete
        for agent in agents {
            assert!(agent.get("name").is_some(), "agent should have name");
            assert!(
                agent.get("description").is_some(),
                "agent should have description"
            );
            assert!(agent.get("source").is_some(), "agent should have source");
            assert!(agent.get("path").is_some(), "agent should have path");
            assert!(
                agent.get("requires_cli").is_some(),
                "agent should have requires_cli"
            );
        }

        // Step 2: Run the no-tools agent (routes to API)
        let run_args = json!({"prompt": "test prompt", "agent_id": "research-agent"})
            .as_object()
            .cloned();
        let run_result = service
            .handle_call("run-subagent", run_args.as_ref())
            .await
            .unwrap();

        let run_id = run_result
            .structured_content
            .as_ref()
            .and_then(|v| v.get("run_id"))
            .and_then(|v| v.as_str())
            .expect("should have run_id");

        assert!(!run_id.is_empty(), "run_id should not be empty");

        // Step 3: Get run status
        let status_args = json!({"run_id": run_id}).as_object().cloned();
        let status_result = service
            .handle_call("get-run-status", status_args.as_ref())
            .await
            .unwrap();

        assert!(
            status_result.structured_content.is_some(),
            "status should have structured content"
        );

        // Step 4: Get run events
        let events_result = service
            .handle_call("get-run-events", status_args.as_ref())
            .await
            .unwrap();

        let events_content = events_result
            .structured_content
            .expect("should have structured content");
        assert!(
            events_content.get("events").is_some(),
            "should have events field"
        );
        assert!(
            events_content.get("total_count").is_some(),
            "should have total_count"
        );
        assert!(
            events_content.get("has_more").is_some(),
            "should have has_more"
        );
    }

    #[tokio::test]
    async fn test_workflow_with_multiple_runs() {
        /*
        GIVEN a service with agents
        WHEN we create multiple runs
        THEN history should track all runs correctly
        */
        let fixture = IntegrationTestFixture::with_agents(&[(
            "simple-agent.md",
            r#"---
name: simple-agent
description: Simple agent
---

Content."#,
        )])
        .unwrap();

        let service = fixture.create_service().unwrap();

        // Create multiple runs
        let mut run_ids = Vec::new();
        for i in 0..3 {
            let args = json!({
                "prompt": format!("test prompt {}", i),
                "agent_id": "simple-agent"
            })
            .as_object()
            .cloned();

            let result = service
                .handle_call("run-subagent", args.as_ref())
                .await
                .unwrap();
            let run_id = result
                .structured_content
                .as_ref()
                .and_then(|v| v.get("run_id"))
                .and_then(|v| v.as_str())
                .map(String::from)
                .unwrap();

            run_ids.push(run_id);
        }

        // Verify history contains all runs
        let history_result = service
            .handle_call("get-run-history", json!({}).as_object())
            .await
            .unwrap();

        let runs = history_result
            .structured_content
            .as_ref()
            .and_then(|v| v.get("runs"))
            .and_then(|v| v.as_array())
            .expect("should have runs array");

        assert_eq!(runs.len(), 3, "history should contain 3 runs");
    }
}

// ============================================================================
// Module: Smart Routing Integration Tests
// ============================================================================

mod smart_routing_tests {
    use super::*;

    /// The run's status message from a synchronous `run-subagent` result.
    fn status_message(result: &rmcp::model::CallToolResult) -> String {
        result.structured_content.as_ref().unwrap()["status"]["message"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    #[tokio::test]
    async fn test_model_based_backend_selection() {
        /*
        GIVEN agents with different model specifications
        WHEN routing without tools
        THEN the backend should be selected based on model name
        */
        let fixture = IntegrationTestFixture::with_agents(&[
            (
                "claude-model-agent.md",
                r#"---
name: claude-model-agent
description: Uses Claude model
model: claude-3-opus
---

Claude agent."#,
            ),
            (
                "gpt-model-agent.md",
                r#"---
name: gpt-model-agent
description: Uses GPT model
model: gpt-4-turbo
---

GPT agent."#,
            ),
            (
                "sonnet-model-agent.md",
                r#"---
name: sonnet-model-agent
description: Uses Sonnet model
model: sonnet
---

Sonnet agent."#,
            ),
        ])
        .unwrap();

        let service = fixture.create_service().unwrap();

        // Each agent reaches the API backend its model names; with no keys
        // set, the adapter's missing-key message shows which one ran.
        for (agent_name, expected) in [
            ("claude-model-agent", "Claude API key not set"),
            ("gpt-model-agent", "Codex API key not set"),
            ("sonnet-model-agent", "Claude API key not set"),
        ] {
            let args = json!({"prompt": "test", "agent_id": agent_name, "execution_mode": "api"})
                .as_object()
                .cloned();
            let result = service
                .handle_call("run-subagent", args.as_ref())
                .await
                .unwrap();

            assert!(
                status_message(&result).contains(expected),
                "agent {agent_name}: {:?}",
                result.structured_content
            );
        }
    }

    #[tokio::test]
    async fn test_fallback_to_default_backend_without_agent_id() {
        /*
        GIVEN a service with default backend configured
        WHEN running without agent_id
        THEN the default backend should be used
        */
        let fixture = IntegrationTestFixture::new().unwrap();
        let service = fixture.create_service().unwrap();

        // Run without agent_id in API mode - the service's default backend
        // (Codex, from create_service) handles it.
        let args = json!({"prompt": "test", "execution_mode": "api"})
            .as_object()
            .cloned();
        let result = service
            .handle_call("run-subagent", args.as_ref())
            .await
            .unwrap();

        assert!(
            status_message(&result).contains("Codex API key not set"),
            "{:?}",
            result.structured_content
        );
    }
}

// ============================================================================
// Module: Event Streaming Integration Tests
// ============================================================================

mod event_streaming_tests {
    use super::*;

    #[tokio::test]
    async fn test_event_streaming_full_flow() {
        /*
        GIVEN a run with multiple events
        WHEN fetching events without since_index
        THEN all events should be returned with proper indices
        */
        let store = Arc::new(MemRunStore::new());
        let run_id = store
            .create_run(RunRequest::new(BackendKind::Codex, "test"))
            .await
            .unwrap();

        // Add events
        for i in 0..5 {
            store
                .append_event(
                    run_id,
                    RunEvent::now(
                        format!("event-{}", i),
                        Some(json!({"step": i, "message": format!("Processing step {}", i)})),
                    ),
                )
                .await
                .unwrap();
        }

        let fixture = IntegrationTestFixture::new().unwrap();
        let service = SubagentService::with_store_and_registry(
            store,
            BackendKind::Codex,
            fixture.registry.clone(),
        )
        .unwrap();

        let args = json!({"run_id": run_id.0.to_string()}).as_object().cloned();
        let result = service
            .handle_call("get-run-events", args.as_ref())
            .await
            .unwrap();

        let content = result.structured_content.unwrap();
        let events = content.get("events").and_then(|v| v.as_array()).unwrap();

        assert_eq!(events.len(), 5, "should return all 5 events");

        // Verify events have sequential indices
        for (i, event) in events.iter().enumerate() {
            assert_eq!(
                event.get("index").and_then(|v| v.as_u64()),
                Some(i as u64),
                "event {} should have correct index",
                i
            );
            assert!(event.get("ts").is_some(), "event should have timestamp");
            assert!(event.get("kind").is_some(), "event should have kind");
        }

        assert_eq!(content.get("total_count").and_then(|v| v.as_u64()), Some(5));
        assert_eq!(
            content.get("has_more").and_then(|v| v.as_bool()),
            Some(false)
        );
    }

    #[tokio::test]
    async fn test_event_streaming_polling_pattern() {
        /*
        GIVEN a run that receives events over time
        WHEN polling with progressive since_index values
        THEN new events should be retrieved incrementally
        */
        let store = Arc::new(MemRunStore::new());
        let run_id = store
            .create_run(RunRequest::new(BackendKind::Codex, "test"))
            .await
            .unwrap();

        let fixture = IntegrationTestFixture::new().unwrap();
        let service = SubagentService::with_store_and_registry(
            store.clone(),
            BackendKind::Codex,
            fixture.registry.clone(),
        )
        .unwrap();

        // Initial poll - no events
        let args = json!({"run_id": run_id.0.to_string()}).as_object().cloned();
        let result = service
            .handle_call("get-run-events", args.as_ref())
            .await
            .unwrap();
        let content = result.structured_content.unwrap();
        assert_eq!(content.get("total_count").and_then(|v| v.as_u64()), Some(0));

        // Add first batch of events
        for i in 0..3 {
            store
                .append_event(run_id, RunEvent::now(format!("batch1-{}", i), None))
                .await
                .unwrap();
        }

        // Poll again - get all events
        let result = service
            .handle_call("get-run-events", args.as_ref())
            .await
            .unwrap();
        let content = result.structured_content.unwrap();
        let events = content.get("events").and_then(|v| v.as_array()).unwrap();
        assert_eq!(events.len(), 3, "should get 3 events");

        // Record last index for incremental polling
        let last_index = events
            .last()
            .and_then(|e| e.get("index").and_then(|v| v.as_u64()))
            .unwrap();
        assert_eq!(last_index, 2);

        // Add second batch of events
        for i in 0..2 {
            store
                .append_event(run_id, RunEvent::now(format!("batch2-{}", i), None))
                .await
                .unwrap();
        }

        // Incremental poll - only new events
        let args = json!({"run_id": run_id.0.to_string(), "since_index": last_index})
            .as_object()
            .cloned();
        let result = service
            .handle_call("get-run-events", args.as_ref())
            .await
            .unwrap();
        let content = result.structured_content.unwrap();
        let events = content.get("events").and_then(|v| v.as_array()).unwrap();

        assert_eq!(events.len(), 2, "should get only 2 new events");
        assert_eq!(
            events[0].get("index").and_then(|v| v.as_u64()),
            Some(3),
            "first new event should be index 3"
        );
    }
}

// ============================================================================
// Module: Error Handling Integration Tests
// ============================================================================

mod error_handling_tests {
    use super::*;

    #[tokio::test]
    async fn test_run_without_prompt_returns_error() {
        /*
        GIVEN a run request without the required prompt field
        WHEN calling run-subagent
        THEN an error should be returned
        */
        let fixture = IntegrationTestFixture::new().unwrap();
        let service = fixture.create_service().unwrap();

        let args = json!({"backend": "codex"}).as_object().cloned();
        let result = service.handle_call("run-subagent", args.as_ref()).await;

        assert!(result.is_err(), "should return error when prompt missing");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("prompt"),
            "error should mention prompt: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_run_with_no_arguments_returns_error() {
        /*
        GIVEN a run request with no arguments at all
        WHEN calling run-subagent
        THEN an error should be returned
        */
        let fixture = IntegrationTestFixture::new().unwrap();
        let service = fixture.create_service().unwrap();

        let result = service.handle_call("run-subagent", None).await;

        assert!(result.is_err(), "should return error when no arguments");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("arguments"),
            "error should mention arguments: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_get_status_with_invalid_run_id_format() {
        /*
        GIVEN an invalid run_id format (not a valid UUID)
        WHEN calling get-run-status
        THEN an error should be returned
        */
        let fixture = IntegrationTestFixture::new().unwrap();
        let service = fixture.create_service().unwrap();

        let args = json!({"run_id": "not-a-valid-uuid"}).as_object().cloned();
        let result = service.handle_call("get-run-status", args.as_ref()).await;

        assert!(result.is_err(), "should return error for invalid UUID");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("invalid run_id"),
            "error should mention invalid run_id: {}",
            err
        );
    }

    #[tokio::test]
    async fn test_download_transcript_secure_reports_unimplemented_as_tool_error() {
        /*
        GIVEN download-transcript-secure is still dispatched though no longer advertised
        WHEN a caller invokes it
        THEN the result is a tool-level error carrying status "unimplemented",
             so a caller branching on is_error never mistakes it for a transcript
        */
        let fixture = IntegrationTestFixture::new().unwrap();
        let service = fixture.create_service().unwrap();

        let result = service
            .handle_call("download-transcript-secure", None)
            .await
            .unwrap();

        assert_eq!(
            result.is_error,
            Some(true),
            "an unimplemented tool must not report success"
        );
        assert_eq!(
            result
                .structured_content
                .as_ref()
                .and_then(|v| v.get("status"))
                .and_then(|s| s.as_str()),
            Some("unimplemented"),
            "structured content should say why it errored"
        );
    }

    #[tokio::test]
    async fn test_get_status_with_missing_run_id() {
        /*
        GIVEN a get-run-status call without run_id
        WHEN executing the call
        THEN an error should be returned
        */
        let fixture = IntegrationTestFixture::new().unwrap();
        let service = fixture.create_service().unwrap();

        let args = json!({}).as_object().cloned();
        let result = service.handle_call("get-run-status", args.as_ref()).await;

        assert!(result.is_err(), "should return error when run_id missing");
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("run_id"),
            "error should mention run_id: {}",
            err
        );
    }
}

// ============================================================================
// Module: CLI Adapter Integration Tests (with mocked binary)
// ============================================================================

// ============================================================================
// Module: Response Schema Compliance Tests
// ============================================================================

mod response_schema_tests {
    use super::*;

    #[tokio::test]
    async fn test_list_agents_response_schema() {
        /*
        GIVEN a list-agents call
        WHEN the response is returned
        THEN it should match the expected schema for Claude Code compatibility
        */
        let fixture = IntegrationTestFixture::with_agents(&[(
            "schema-test-agent.md",
            r#"---
name: schema-test-agent
description: For schema testing
tools: Read
model: sonnet
---

Content."#,
        )])
        .unwrap();

        let service = fixture.create_service().unwrap();
        let result = service.handle_call("list-agents", None).await.unwrap();

        // Verify response structure
        assert!(result.structured_content.is_some());
        let content = result.structured_content.unwrap();

        // Must have "agents" array
        let agents = content.get("agents").and_then(|v| v.as_array());
        assert!(agents.is_some(), "must have agents array");

        let agent = &agents.unwrap()[0];

        // Verify all required fields are present
        assert!(agent.get("name").is_some(), "agent must have name");
        assert!(
            agent.get("description").is_some(),
            "agent must have description"
        );
        assert!(agent.get("tools").is_some(), "agent must have tools");
        assert!(agent.get("source").is_some(), "agent must have source");
        assert!(agent.get("path").is_some(), "agent must have path");
        assert!(
            agent.get("requires_cli").is_some(),
            "agent must have requires_cli"
        );

        // Verify types
        assert!(agent["name"].is_string());
        assert!(agent["description"].is_string());
        assert!(agent["tools"].is_array());
        assert!(agent["source"].is_string());
        assert!(agent["path"].is_string());
        assert!(agent["requires_cli"].is_boolean());
    }

    #[tokio::test]
    async fn test_run_subagent_response_schema() {
        /*
        GIVEN a run-subagent call
        WHEN the response is returned
        THEN it should match the expected schema
        */
        let fixture = IntegrationTestFixture::new().unwrap();
        let service = fixture.create_service().unwrap();

        let args = json!({"prompt": "test"}).as_object().cloned();
        let result = service
            .handle_call("run-subagent", args.as_ref())
            .await
            .unwrap();

        let content = result.structured_content.unwrap();

        // Must have run_id
        let run_id = content.get("run_id");
        assert!(run_id.is_some(), "must have run_id");
        assert!(run_id.unwrap().is_string(), "run_id must be string");

        // Should have status
        assert!(content.get("status").is_some(), "should have status");

        // Should have events array
        let events = content.get("events");
        assert!(events.is_some(), "should have events");
        assert!(events.unwrap().is_array(), "events must be array");
    }

    #[tokio::test]
    async fn test_get_run_events_response_schema() {
        /*
        GIVEN a get-run-events call
        WHEN the response is returned
        THEN it should match the expected schema for Claude Code compatibility
        */
        let store = Arc::new(MemRunStore::new());
        let run_id = store
            .create_run(RunRequest::new(BackendKind::Codex, "test"))
            .await
            .unwrap();

        // Add an event
        store
            .append_event(
                run_id,
                RunEvent::now("test-event", Some(json!({"key": "value"}))),
            )
            .await
            .unwrap();

        let fixture = IntegrationTestFixture::new().unwrap();
        let service = SubagentService::with_store_and_registry(
            store,
            BackendKind::Codex,
            fixture.registry.clone(),
        )
        .unwrap();

        let args = json!({"run_id": run_id.0.to_string()}).as_object().cloned();
        let result = service
            .handle_call("get-run-events", args.as_ref())
            .await
            .unwrap();

        let content = result.structured_content.unwrap();

        // Verify required fields
        assert!(content.get("run_id").is_some(), "must have run_id");
        assert!(content.get("events").is_some(), "must have events");
        assert!(
            content.get("total_count").is_some(),
            "must have total_count"
        );
        assert!(content.get("has_more").is_some(), "must have has_more");

        // Verify types
        assert!(content["run_id"].is_string());
        assert!(content["events"].is_array());
        assert!(content["total_count"].is_number());
        assert!(content["has_more"].is_boolean());

        // Verify event schema
        let events = content["events"].as_array().unwrap();
        if !events.is_empty() {
            let event = &events[0];
            assert!(event.get("index").is_some(), "event must have index");
            assert!(event.get("ts").is_some(), "event must have ts");
            assert!(event.get("kind").is_some(), "event must have kind");

            assert!(event["index"].is_number());
            assert!(event["ts"].is_string());
            assert!(event["kind"].is_string());
        }
    }
}
