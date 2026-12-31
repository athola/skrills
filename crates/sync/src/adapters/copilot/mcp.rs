//! MCP server reading and writing for Copilot adapter.

use super::paths::mcp_config_path;
use crate::adapters::json_config::{self, Dialect};
use crate::common::{McpServer, McpTransport};
use crate::report::WriteReport;
use crate::Result;
use std::collections::HashMap;
use std::path::Path;
use tracing::warn;

/// Reads MCP servers from the mcp-config.json file.
pub fn read_mcp_servers(root: &Path) -> Result<HashMap<String, McpServer>> {
    let path = mcp_config_path(root);
    let config = json_config::read_json(&path)?;

    let mut servers = HashMap::new();
    if let Some(mcp) = config.get("mcpServers").and_then(|v| v.as_object()) {
        for (name, server_config) in mcp {
            if server_config.get("type").and_then(|v| v.as_str()) == Some("sse") {
                warn!(server = %name, "Skipping SSE MCP server; sync carries only stdio and http");
                continue;
            }
            let command = server_config
                .get("command")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let url = server_config
                .get("url")
                .and_then(|v| v.as_str())
                .filter(|u| !u.is_empty());

            // Skip MCP servers with neither a command nor a url
            if command.is_empty() && url.is_none() {
                // Logged only: a library printing to stderr corrupted the TUI.
                warn!(
                    server = %name,
                    path = %path.display(),
                    "Skipping MCP server with neither 'command' nor 'url'"
                );
                continue;
            }

            // Parse args with warnings for wrong types
            let args = match server_config.get("args") {
                Some(v) if v.is_array() => {
                    let mut result = Vec::new();
                    for (i, item) in v.as_array().unwrap().iter().enumerate() {
                        if let Some(s) = item.as_str() {
                            result.push(s.to_string());
                        } else {
                            warn!(
                                server = %name,
                                index = i,
                                value_type = ?item,
                                "Skipping non-string value in MCP server args"
                            );
                        }
                    }
                    result
                }
                Some(v) => {
                    // args exists but is wrong type (e.g., string instead of array)
                    warn!(
                        server = %name,
                        expected = "array",
                        actual = ?v,
                        "MCP server 'args' has wrong type, expected array"
                    );
                    Vec::new()
                }
                None => Vec::new(),
            };

            // Parse env with warnings for wrong types
            let env = match server_config.get("env") {
                Some(v) if v.is_object() => {
                    let mut result = HashMap::new();
                    for (k, val) in v.as_object().unwrap() {
                        if let Some(s) = val.as_str() {
                            result.insert(k.clone(), s.to_string());
                        } else {
                            warn!(
                                server = %name,
                                key = %k,
                                value_type = ?val,
                                "Skipping non-string value in MCP server env"
                            );
                        }
                    }
                    result
                }
                Some(v) => {
                    // env exists but is wrong type (e.g., array instead of object)
                    warn!(
                        server = %name,
                        expected = "object",
                        actual = ?v,
                        "MCP server 'env' has wrong type, expected object"
                    );
                    HashMap::new()
                }
                None => HashMap::new(),
            };

            let server = McpServer {
                name: name.clone(),
                transport: if command.is_empty() {
                    McpTransport::Http
                } else {
                    McpTransport::Stdio
                },
                command: command.to_string(),
                args,
                env,
                url: url.map(str::to_string),
                headers: json_config::string_table_at(server_config, "headers"),
                enabled: json_config::is_enabled(server_config),
                allowed_tools: json_config::strings_at(server_config, "allowedTools"),
                disabled_tools: json_config::strings_at(server_config, "disabledTools"),
            };
            servers.insert(name.clone(), server);
        }
    }

    Ok(servers)
}

/// Writes MCP servers to the mcp-config.json file, merged by name into what
/// is already there.
pub fn write_mcp_servers(root: &Path, servers: &HashMap<String, McpServer>) -> Result<WriteReport> {
    let path = mcp_config_path(root);
    let mut config = json_config::load_object(&path)?;
    let report = json_config::merge_servers(&mut config, servers, Dialect::Copilot, "copilot")?;
    if report.written > 0 {
        json_config::write_json_config(&path, &config)?;
    }
    Ok(report)
}
