# Subagents

This crate provides subagent capabilities for Skrills, enabling task delegation to specialized agents.

## Quick Start

1. **Run** the server. The `skrills` binary enables the `subagents` feature by default:
   ```bash
   cargo run -p skrills -- serve
   ```

2. **Use** via MCP tools:
   - `list-subagents`: View available templates.
   - `run-subagent`: Execute a task (e.g., `{ "prompt": "list files", "backend": "codex" }`).
   - `get-run-status`: Check progress using `run_id`.

3. **Configure**: Set `SKRILLS_SUBAGENTS_DEFAULT_BACKEND=claude` to change the default adapter.

> **Note**: Async runs and secure transcripts require the Codex backend. WebSocket/HTTP streaming is planned.