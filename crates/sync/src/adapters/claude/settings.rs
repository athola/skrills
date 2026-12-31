//! MCP server and preference reading/writing for the Claude adapter.
//!
//! MCP servers (transport, auth, tool gates) live in the user-scope
//! `mcpServers` of `~/.claude.json`, the only user-level place Claude Code
//! loads them from; `~/.claude/settings.json` carries the `model`.

use crate::adapters::json_config::{self, Dialect};
use crate::common::{McpServer, McpTransport, Preferences};
use crate::report::WriteReport;
use crate::Result;

use std::collections::HashMap;

use super::ClaudeAdapter;

pub(super) fn read_mcp_servers_impl(adapter: &ClaudeAdapter) -> Result<HashMap<String, McpServer>> {
    let settings = json_config::read_json(&adapter.mcp_config_path())?;

    let mut servers = HashMap::new();
    if let Some(mcp) = settings.get("mcpServers").and_then(|v| v.as_object()) {
        for (name, config) in mcp {
            // Determine transport type from "type" field (default to stdio)
            let transport = match config.get("type").and_then(|v| v.as_str()) {
                Some("http") => McpTransport::Http,
                Some("stdio") | None => McpTransport::Stdio,
                Some(other) => {
                    // Read as stdio, an `sse` server would later be written back
                    // with an empty command and no URL. Leaving it out keeps the
                    // target's own copy, since writers merge by name.
                    tracing::warn!(
                        unknown_type = other,
                        name = %name,
                        "Skipping MCP server with a transport sync cannot carry"
                    );
                    continue;
                }
            };

            let server = McpServer {
                name: name.clone(),
                transport,
                command: config
                    .get("command")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                args: json_config::strings_at(config, "args"),
                env: json_config::string_table_at(config, "env").unwrap_or_default(),
                url: config.get("url").and_then(|v| v.as_str()).map(String::from),
                headers: json_config::string_table_at(config, "headers"),
                enabled: json_config::is_enabled(config),
                allowed_tools: json_config::strings_at(config, "allowedTools"),
                disabled_tools: json_config::strings_at(config, "disabledTools"),
            };

            // Warn if HTTP transport is missing URL (required for HTTP servers)
            if server.transport == McpTransport::Http && server.url.is_none() {
                tracing::warn!(
                    name = %name,
                    "HTTP MCP server is missing required 'url' field"
                );
            }

            servers.insert(name.clone(), server);
        }
    }

    Ok(servers)
}

pub(super) fn read_preferences_impl(adapter: &ClaudeAdapter) -> Result<Preferences> {
    json_config::read_preferences(&adapter.settings_path())
}

pub(super) fn write_mcp_servers_impl(
    adapter: &ClaudeAdapter,
    servers: &HashMap<String, McpServer>,
) -> Result<WriteReport> {
    let path = adapter.mcp_config_path();
    let mut settings = json_config::load_object(&path)?;
    let report = json_config::merge_servers(&mut settings, servers, Dialect::Claude, "claude")?;
    if report.written > 0 {
        json_config::write_json_config(&path, &settings)?;
    }
    Ok(report)
}

pub(super) fn write_preferences_impl(
    adapter: &ClaudeAdapter,
    prefs: &Preferences,
) -> Result<WriteReport> {
    json_config::write_model(&adapter.settings_path(), prefs.model.as_deref())
}
