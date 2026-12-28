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
//! `args` or `url` with the text `[redacted]`.

use axum::{http::StatusCode, routing::get, Json, Router};
use serde::Serialize;
use skrills_sync::adapters::traits::AgentAdapter;
use skrills_sync::common::{McpServer, McpTransport};
use skrills_sync::{ClaudeAdapter, CodexAdapter, CopilotAdapter, CursorAdapter};
use std::collections::HashMap;

/// Placeholder that replaces credential values in API responses.
const REDACTED: &str = "[redacted]";

/// Fragments that mark a flag or variable name as carrying a secret.
const SECRET_MARKERS: &[&str] = &[
    "token",
    "key",
    "secret",
    "password",
    "passwd",
    "pwd",
    "auth",
    "credential",
    "bearer",
    "cookie",
    "session",
];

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

fn looks_secret(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SECRET_MARKERS.iter().any(|m| lower.contains(m))
}

/// Whether the next argument is curl's `user:password`: `--user`,
/// `--proxy-user`, `-u`, `-U`, or a short-flag cluster ending in one (`-su`).
fn is_user_flag(arg: &str) -> bool {
    match arg.strip_prefix('-') {
        Some(long) if long.starts_with('-') => matches!(long, "-user" | "-proxy-user"),
        Some(cluster) => {
            // curl has digits and `#`, `:` among its short flags (`-4u`).
            cluster.ends_with(['u', 'U'])
                && cluster
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '#' | ':'))
        }
        None => false,
    }
}

/// The flag part of a user flag with `user:password` attached:
/// `--user=me:pw`, `-ume:pw`, `-sume:pw`.
fn attached_user_flag(arg: &str) -> Option<&str> {
    let flag = match arg.strip_prefix("--") {
        Some(_) => ["--user=", "--proxy-user="]
            .into_iter()
            .find(|flag| arg.starts_with(flag))?,
        None if arg.starts_with('-') => &arg[..=arg.find(['u', 'U'])?],
        None => return None,
    };
    let cluster = flag.trim_start_matches('-');
    if !flag.starts_with("--")
        && !cluster
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '#' | ':'))
    {
        return None;
    }
    let value = &arg[flag.len()..];
    (value.contains(':') && !is_web_url(value)).then_some(flag)
}

/// `-u` is also a common short form of `--url`; [`redact_url`] handles those.
fn is_web_url(value: &str) -> bool {
    value.starts_with("http://") || value.starts_with("https://")
}

/// Redact secret-looking values in a command line.
///
/// Handles `--flag value`, `--flag=value`, `NAME=value`, header-style
/// arguments such as `Authorization: Bearer ...`, and URLs (bare or as the
/// value of `name=`), whose user info and query values are removed. A
/// `user:password` after one of curl's user flags is withheld whole: with many
/// services the user is the token (`sk_live_x:`, `ghp_x:x-oauth-basic`).
fn redact_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(args.len());
    let mut redact_next = false;
    for arg in args {
        if redact_next {
            out.push(REDACTED.to_string());
            redact_next = false;
            continue;
        }
        // First, since a password may itself look like `name=value` or a URL.
        if out.last().is_some_and(|flag: &String| is_user_flag(flag))
            && arg.contains(':')
            && !is_web_url(arg)
        {
            out.push(REDACTED.to_string());
            continue;
        }
        if let Some(flag) = attached_user_flag(arg) {
            out.push(format!("{flag}{REDACTED}"));
            continue;
        }
        // A `=` inside a URL (a query string) does not make it `name=value`.
        if let Some(shown) = redact_after_secret_name(arg) {
            out.push(shown);
            continue;
        }
        if let Some((name, value)) = arg.split_once('=').filter(|(n, _)| !n.contains("://")) {
            if value.contains("://") {
                out.push(format!("{name}={}", redact_url(value)));
                continue;
            }
        }
        if arg.contains("://") {
            // A bare URL or DSN carries its credentials in user info or the
            // query, which `redact_url` strips.
            out.push(redact_url(arg));
            continue;
        }
        if arg.starts_with('-') && !arg.contains('=') && looks_secret(arg) {
            redact_next = true;
        }
        // An auth scheme split from its credential: `Bearer <token>`.
        if arg.eq_ignore_ascii_case("bearer") || arg.eq_ignore_ascii_case("basic") {
            redact_next = true;
        }
        out.push(arg.clone());
    }
    out
}

/// `arg` with everything after a secret name withheld: `TOKEN=x`,
/// `--env=TOKEN=x`, `X-Api-Key: x`. The first `=` or `:` with such a name
/// before it ends the name, since the secret may hold either.
fn redact_after_secret_name(arg: &str) -> Option<String> {
    for (at, separator) in arg.match_indices(['=', ':']) {
        // The rest is a URL, which `redact_url` handles.
        if separator == ":" && arg[at..].starts_with("://") {
            return None;
        }
        if looks_secret(&arg[..at]) {
            let space = if separator == ":" { " " } else { "" };
            return Some(format!("{}{separator}{space}{REDACTED}", &arg[..at]));
        }
    }
    None
}

/// Redacts a shell command line the way [`redact_args`] redacts argv. The
/// line is split on whitespace with quotes dropped, so the result is for
/// display, not for running.
///
/// The split loses where a secret holding spaces ends. After a secret header
/// (`X-Api-Key: value`), or a withheld word that may go on in the next one,
/// nothing more is shown.
pub(crate) fn redact_command_line(command: &str) -> String {
    let raw: Vec<&str> = command.split_whitespace().collect();
    let words: Vec<String> = raw
        .iter()
        .map(|w| w.trim_matches(['\'', '"']).to_string())
        .collect();
    let mut shown = redact_args(&words);
    let end = (0..shown.len()).find(|&i| {
        shown[i] != words[i]
            && (shown[i].ends_with(&format!(": {REDACTED}")) || may_continue(raw[i]))
    });
    if let Some(end) = end {
        shown.truncate(end + 1);
    }
    shown.join(" ")
}

/// Whether a word of a shell command may be only the start of an argument: it
/// leaves a quote open or holds a backslash. The word may itself be inside
/// quotes, so an odd number of either quote counts too.
fn may_continue(raw: &str) -> bool {
    let mut open = None;
    for c in raw.chars().filter(|c| matches!(c, '\'' | '"')) {
        open = match open {
            None => Some(c),
            Some(quote) if quote == c => None,
            other => other,
        };
    }
    let odd = |quote| raw.matches(quote).count() % 2 == 1;
    open.is_some() || odd('\'') || odd('"') || raw.contains('\\')
}

/// Strip credentials from a URL: user info, and the value of every query
/// parameter. An unparseable URL is withheld entirely.
fn redact_url(raw: &str) -> String {
    let Ok(mut url) = reqwest::Url::parse(raw) else {
        return REDACTED.to_string();
    };
    if !url.username().is_empty() || url.password().is_some() {
        // Both setters only fail for URLs that cannot carry user info, in
        // which case there is nothing to strip.
        let _ = url.set_username("");
        let _ = url.set_password(None);
    }
    if url.query().is_some() {
        let keys: Vec<String> = url.query_pairs().map(|(k, _)| k.into_owned()).collect();
        url.query_pairs_mut()
            .clear()
            .extend_pairs(keys.iter().map(|k| (k.as_str(), REDACTED)));
    }
    url.to_string()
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
        command: server.command,
        args: redact_args(&server.args),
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

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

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
    fn secret_args_are_redacted() {
        let args = strings(&[
            "-y",
            "@modelcontextprotocol/server-github",
            "--api-key",
            "sk-live-1",
            "--token=tok-2",
            "OPENAI_API_KEY=sk-3",
            "Authorization: Bearer tok-4",
            "--port",
            "8080",
            "https://example.com/mcp",
        ]);
        let out = redact_args(&args);
        let joined = out.join(" ");
        for secret in ["sk-live-1", "tok-2", "sk-3", "tok-4"] {
            assert!(!joined.contains(secret), "{secret} leaked: {joined}");
        }
        assert!(joined.contains("--port 8080"), "{joined}");
        assert!(joined.contains("https://example.com/mcp"), "{joined}");
        assert!(joined.contains("@modelcontextprotocol/server-github"));
    }

    /// A quoted secret can hold spaces, and only its first word was withheld.
    #[test]
    fn a_quoted_secret_is_withheld_to_its_end() {
        for command in [
            "AUTH_HEADER='Authorization: token hunter2' run",
            "tool --auth-header='X-Api-Key: hunter2'",
            "docker run -e \"AUTH_TOKEN=Authorization: token hunter2\" img",
            "tool --password 'two hunter2'",
            "PASSWORD=two\\ hunter2 run",
            "curl -u 'me:two hunter2' x",
            "AUTH='a: hunter2' curl -H 'X-Api-Key: hunter2'",
            r#"tool --password "a\" hunter2""#,
            r"tool --password 'it'\''s hunter2'",
            r#"tool --password 'a"'"b hunter2""#,
            "tool --password 'two hunter2key:rest'",
            "tool --password hunter2key:rest",
            "curl -u hunter2key:pw x",
            "docker run --env=API_TOKEN=abc:hunter2 img",
            "docker run --env=API_TOKEN=hunter2 img",
            "docker run --env='API_TOKEN=two hunter2' img",
            "curl -H X-Api-Key:https://a/hunter2",
        ] {
            let shown = redact_command_line(command);
            assert!(!shown.contains("hunter2"), "{command} -> {shown}");
            assert!(shown.contains(REDACTED), "{command} -> {shown}");
        }
        assert_eq!(
            redact_command_line("tool --password='a:b' --verbose"),
            format!("tool --password={REDACTED} --verbose")
        );
    }

    /// The first separator after a secret name ends the name, whichever it is.
    #[test]
    fn what_follows_a_secret_name_is_withheld_whatever_separates_it() {
        for (arg, shown) in [
            (
                "Authorization: Basic aHVudGVyMg==",
                "Authorization: [redacted]",
            ),
            ("--password=a:b", "--password=[redacted]"),
            ("--env=API_TOKEN=abc:def", "--env=API_TOKEN=[redacted]"),
            ("--header=X-Api-Key: a=b", "--header=X-Api-Key: [redacted]"),
            ("X-Api-Key:https://a/b", "X-Api-Key: [redacted]"),
        ] {
            assert_eq!(redact_args(&strings(&[arg])), [shown], "{arg}");
        }
    }

    #[test]
    fn url_shaped_args_lose_their_credentials() {
        let args = strings(&[
            "postgresql://user:hunter2@db/app",
            "--url=https://h/mcp?token=abc",
            "DATABASE_URL=postgres://u:pw@h/db?sslmode=require",
        ]);
        let out = redact_args(&args);
        let joined = out.join(" ");
        for secret in ["hunter2", "abc", "pw@", "u:pw"] {
            assert!(!joined.contains(secret), "{secret} leaked: {joined}");
        }
        assert_eq!(out[0], "postgresql://db/app", "{joined}");
        assert!(out[1].starts_with("--url=https://h/mcp?token="), "{joined}");
    }

    #[test]
    fn url_credentials_and_query_values_are_redacted() {
        let out = redact_url("https://user:pass@api.example.com/mcp?api_key=abc&mode=x");
        assert!(!out.contains("user"), "{out}");
        assert!(!out.contains("pass"), "{out}");
        assert!(!out.contains("abc"), "{out}");
        assert!(out.starts_with("https://api.example.com/mcp?"), "{out}");
        assert!(out.contains("api_key="), "{out}");

        assert_eq!(
            redact_url("https://example.com/mcp"),
            "https://example.com/mcp"
        );
        assert_eq!(redact_url("not a url with secret"), REDACTED);
    }
}
