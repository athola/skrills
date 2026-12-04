//! MCP server configuration.

use super::*;

#[test]
fn mcp_round_trip() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let mut servers = HashMap::new();
    servers.insert(
        "test-server".to_string(),
        McpServer {
            name: "test-server".to_string(),
            transport: McpTransport::Stdio,
            command: "/usr/bin/test-server".to_string(),
            args: vec!["--port".to_string(), "3000".to_string()],
            env: HashMap::new(),
            url: None,
            headers: None,
            enabled: true,
            allowed_tools: vec![],
            disabled_tools: vec![],
        },
    );

    let report = adapter.write_mcp_servers(&servers).unwrap();
    assert_eq!(report.written, 1);

    let read_back = adapter.read_mcp_servers().unwrap();
    assert_eq!(read_back.len(), 1);
    let server = read_back.get("test-server").unwrap();
    assert_eq!(server.command, "/usr/bin/test-server");
    assert_eq!(server.args, vec!["--port", "3000"]);
}

#[test]
fn mcp_read_with_tool_configs() {
    let tmp = TempDir::new().unwrap();
    let mcp_path = tmp.path().join("mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{
        "mcpServers": {
            "restricted-server": {
                "command": "/usr/bin/mcp-server",
                "args": ["--port", "3000"],
                "allowedTools": ["read_file", "search_*"],
                "disabledTools": ["delete_file", "write_file"]
            }
        }
    }"#,
    )
    .unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let servers = adapter.read_mcp_servers().unwrap();

    let server = servers.get("restricted-server").unwrap();
    assert_eq!(server.allowed_tools, vec!["read_file", "search_*"]);
    assert_eq!(server.disabled_tools, vec!["delete_file", "write_file"]);
}

#[test]
fn mcp_write_preserves_tool_configs() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let mut servers = HashMap::new();
    servers.insert(
        "my-server".to_string(),
        McpServer {
            name: "my-server".to_string(),
            transport: McpTransport::Stdio,
            command: "/bin/server".to_string(),
            args: vec![],
            env: HashMap::new(),
            url: None,
            headers: None,
            enabled: true,
            allowed_tools: vec!["tool_a".to_string(), "tool_b".to_string()],
            disabled_tools: vec!["tool_c".to_string()],
        },
    );

    adapter.write_mcp_servers(&servers).unwrap();

    let read_back = adapter.read_mcp_servers().unwrap();
    let server = read_back.get("my-server").unwrap();
    assert_eq!(
        server.allowed_tools,
        vec!["tool_a".to_string(), "tool_b".to_string()]
    );
    assert_eq!(server.disabled_tools, vec!["tool_c".to_string()]);
}

#[test]
fn mcp_empty_tool_configs_omitted_from_json() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let mut servers = HashMap::new();
    servers.insert(
        "clean-server".to_string(),
        McpServer {
            name: "clean-server".to_string(),
            transport: McpTransport::Stdio,
            command: "/bin/server".to_string(),
            args: vec![],
            env: HashMap::new(),
            url: None,
            headers: None,
            enabled: true,
            allowed_tools: vec![],
            disabled_tools: vec![],
        },
    );

    adapter.write_mcp_servers(&servers).unwrap();

    let content = std::fs::read_to_string(tmp.path().join("mcp.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&content).unwrap();
    let server_json = &settings["mcpServers"]["clean-server"];
    assert!(server_json.get("allowedTools").is_none());
    assert!(server_json.get("disabledTools").is_none());
}

#[test]
fn mcp_http_transport_detected() {
    let tmp = TempDir::new().unwrap();
    let mcp_path = tmp.path().join("mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{
        "mcpServers": {
            "remote-server": {
                "url": "https://mcp.example.com/v1",
                "headers": {"Authorization": "Bearer tok"}
            }
        }
    }"#,
    )
    .unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let servers = adapter.read_mcp_servers().unwrap();
    let server = servers.get("remote-server").unwrap();
    assert_eq!(server.transport, McpTransport::Http);
    assert_eq!(server.url.as_deref(), Some("https://mcp.example.com/v1"));
    assert!(
        server.command.is_empty(),
        "HTTP server should have no command"
    );
}

#[test]
fn mcp_skips_entries_without_command_or_url() {
    let tmp = TempDir::new().unwrap();
    let mcp_path = tmp.path().join("mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{
        "mcpServers": {
            "broken": {"args": ["--verbose"]},
            "valid": {"command": "/usr/bin/server"}
        }
    }"#,
    )
    .unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let servers = adapter.read_mcp_servers().unwrap();
    assert_eq!(servers.len(), 1, "broken entry should be skipped");
    assert!(servers.contains_key("valid"));
}

#[test]
fn mcp_disabled_server_preserved() {
    let tmp = TempDir::new().unwrap();
    let mcp_path = tmp.path().join("mcp.json");
    std::fs::write(
        &mcp_path,
        r#"{
        "mcpServers": {
            "dormant": {
                "command": "/usr/bin/server",
                "enabled": false
            }
        }
    }"#,
    )
    .unwrap();

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let servers = adapter.read_mcp_servers().unwrap();
    let server = servers.get("dormant").unwrap();
    assert!(!server.enabled, "disabled flag should be preserved");
}

#[test]
fn mcp_skip_unchanged_on_second_write() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let mut servers = HashMap::new();
    servers.insert(
        "stable".to_string(),
        McpServer {
            name: "stable".to_string(),
            transport: McpTransport::Stdio,
            command: "/usr/bin/server".to_string(),
            args: vec![],
            env: HashMap::new(),
            url: None,
            headers: None,
            enabled: true,
            allowed_tools: vec![],
            disabled_tools: vec![],
        },
    );

    let first = adapter.write_mcp_servers(&servers).unwrap();
    assert_eq!(first.written, 1);

    let second = adapter.write_mcp_servers(&servers).unwrap();
    assert_eq!(second.written, 0, "unchanged MCP config should be skipped");
    assert_eq!(second.skipped.len(), 1);
}

#[test]
fn mcp_empty_servers_returns_empty_report() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let servers = HashMap::new();
    let report = adapter.write_mcp_servers(&servers).unwrap();
    assert_eq!(report.written, 0);
    assert!(report.skipped.is_empty());
}

#[test]
fn mcp_nonexistent_file_returns_empty() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let servers = adapter.read_mcp_servers().unwrap();
    assert!(servers.is_empty());
}
