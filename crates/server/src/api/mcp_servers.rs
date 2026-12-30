//! MCP Servers API endpoints.
//!
//! REST API for discovering MCP server configurations across all CLI adapters.
//!
//! ## Endpoints
//!
//! | Method | Path | Description |
//! |--------|------|-------------|
//! | GET | `/api/mcp-servers` | List MCP servers from all adapters |
//!
//! Configured servers routinely carry credentials (API keys in `env`, tokens
//! in `args` or the URL). The response keeps the shape of each entry but
//! replaces every environment value and anything that looks like a secret in
//! `command`, `args` or `url` with the text `[redacted]`.

use axum::{http::StatusCode, routing::get, Json, Router};
use serde::Serialize;
use skrills_sync::adapters::traits::AgentAdapter;
use skrills_sync::common::{McpServer, McpTransport};
use skrills_sync::redact::{redact_args, redact_command_line, redact_url, REDACTED};
use skrills_sync::{ClaudeAdapter, CodexAdapter, CopilotAdapter, CursorAdapter};
use std::collections::HashMap;

/// MCP server info for API response.
#[derive(Debug, Serialize)]
pub struct McpServerResponse {
    pub name: String,
    pub source: String,
    pub transport: String,
    pub command: String,
    pub args: Vec<String>,
    /// Environment variable names; every value is redacted.
    pub env: HashMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    pub enabled: bool,
    pub allowed_tools: Vec<String>,
    pub disabled_tools: Vec<String>,
}

/// Aggregated response for all MCP servers.
#[derive(Debug, Serialize)]
pub struct McpServersListResponse {
    pub servers: Vec<McpServerResponse>,
    pub total: usize,
}

/// Build the API view of one configured server with credentials removed.
fn to_response(name: String, source: &str, server: McpServer) -> McpServerResponse {
    McpServerResponse {
        name,
        source: source.to_string(),
        transport: match server.transport {
            McpTransport::Stdio => "stdio".to_string(),
            McpTransport::Http => "http".to_string(),
        },
        args: redact_args(&server.command, &server.args),
        command: redact_command_line(&server.command),
        env: server
            .env
            .into_keys()
            .map(|k| (k, REDACTED.to_string()))
            .collect(),
        url: server.url.as_deref().map(redact_url),
        enabled: server.enabled,
        allowed_tools: server.allowed_tools,
        disabled_tools: server.disabled_tools,
    }
}

/// Read MCP servers from a single adapter, tagging each with the source name.
fn collect_from_adapter(
    adapter: &dyn AgentAdapter,
    source: &str,
    out: &mut Vec<McpServerResponse>,
) {
    match adapter.read_mcp_servers() {
        Ok(servers) => {
            for (name, server) in servers {
                out.push(to_response(name, source, server));
            }
        }
        Err(e) => {
            tracing::warn!(source, error = %e, "could not read MCP server configuration");
        }
    }
}

fn adapter_unavailable(source: &str, error: &dyn std::fmt::Display) {
    tracing::warn!(source, error = %error, "MCP server adapter unavailable");
}

/// Read every adapter's configuration. Blocking file I/O.
fn collect_all_servers() -> McpServersListResponse {
    let mut servers = Vec::new();

    match ClaudeAdapter::new() {
        Ok(adapter) => collect_from_adapter(&adapter, "claude", &mut servers),
        Err(e) => adapter_unavailable("claude", &e),
    }
    match CodexAdapter::new() {
        Ok(adapter) => collect_from_adapter(&adapter, "codex", &mut servers),
        Err(e) => adapter_unavailable("codex", &e),
    }
    match CopilotAdapter::new() {
        Ok(adapter) => collect_from_adapter(&adapter, "copilot", &mut servers),
        Err(e) => adapter_unavailable("copilot", &e),
    }
    match CursorAdapter::new() {
        Ok(adapter) => collect_from_adapter(&adapter, "cursor", &mut servers),
        Err(e) => adapter_unavailable("cursor", &e),
    }

    servers.sort_by(|a, b| a.source.cmp(&b.source).then(a.name.cmp(&b.name)));
    let total = servers.len();
    McpServersListResponse { servers, total }
}

/// List MCP servers from all adapters.
async fn list_mcp_servers() -> Result<Json<McpServersListResponse>, StatusCode> {
    tokio::task::spawn_blocking(collect_all_servers)
        .await
        .map(Json)
        .map_err(|e| {
            tracing::warn!(error = %e, "MCP server listing task panicked");
            StatusCode::INTERNAL_SERVER_ERROR
        })
}

/// Create MCP servers API routes.
pub fn mcp_servers_routes() -> Router {
    Router::new().route("/api/mcp-servers", get(list_mcp_servers))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn env_values_are_redacted_but_names_kept() {
        let server: McpServer = serde_json::from_value(serde_json::json!({
            "name": "gh",
            "command": "npx",
            "env": {"GITHUB_TOKEN": "ghp_live_secret", "LOG_LEVEL": "debug"},
        }))
        .unwrap();
        let resp = to_response("gh".into(), "claude", server);
        let body = serde_json::to_string(&resp).unwrap();
        assert!(!body.contains("ghp_live_secret"), "{body}");
        assert!(!body.contains("debug"), "{body}");
        assert_eq!(
            resp.env.get("GITHUB_TOKEN").map(String::as_str),
            Some(REDACTED)
        );
        assert!(resp.env.contains_key("LOG_LEVEL"));
    }

    #[test]
    fn credentials_in_command_args_and_url_are_redacted() {
        let server: McpServer = serde_json::from_value(serde_json::json!({
            "name": "api",
            "command": "env TOKEN=hunter2 npx",
            "args": ["--api-key", "hunter2", "--port", "8080"],
            "url": "https://me:hunter2@example.com/mcp",
        }))
        .unwrap();

        let resp = to_response("api".into(), "claude", server);

        assert_eq!(resp.command, format!("env TOKEN={REDACTED} …"));
        assert_eq!(resp.args, ["--api-key", REDACTED, "--port", "8080"]);
        assert_eq!(resp.url.as_deref(), Some("https://example.com/mcp"));
    }

    /// `-p` is a password for some programs, so the program must be known.
    #[test]
    fn args_are_redacted_for_the_program_they_belong_to() {
        let server: McpServer = serde_json::from_value(serde_json::json!({
            "name": "db",
            "command": "/usr/bin/mysql",
            "args": ["-phunter2", "app"],
        }))
        .unwrap();

        let resp = to_response("db".into(), "claude", server);

        assert_eq!(resp.args, [&format!("-p{REDACTED}"), "app"]);
    }
}
