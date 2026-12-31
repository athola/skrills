//! Shared reading, encoding and merging of JSON MCP server maps.
//!
//! Claude (`~/.claude.json`), Copilot (`mcp-config.json`) and Cursor
//! (`mcp.json`) all keep MCP servers as a JSON object keyed by server name
//! under `mcpServers`. Codex keeps them in `config.toml` (see `codex_toml`). Each writer used to build a
//! fresh object from the source and assign it over the target's, so every
//! server that only the target knew about was deleted on each sync, and a
//! source with no servers emptied the target. Writers now merge through
//! [`merge_servers`].

use crate::common::{McpServer, McpTransport, Preferences};
use crate::report::{SkipReason, WriteReport};
use crate::Result;
use anyhow::anyhow;
use serde_json::{Map, Value};
use std::collections::HashMap;
use std::path::Path;

/// Per-server keys a writer owns. A key outside this list (a newer schema
/// field, a comment-like `_note`) is left as the user wrote it.
const MANAGED_KEYS: &[&str] = &[
    "type",
    "command",
    "args",
    "env",
    "url",
    "headers",
    "disabled",
    "enabled",
    "allowedTools",
    "disabledTools",
];

/// How a target spells the fields that differ between tools.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dialect {
    /// Claude: `type`/`url`/`headers` for HTTP, `disabled: true`.
    Claude,
    /// Copilot CLI: `type: "local"` or `"http"`, a `tools` list (`["*"]`
    /// unless the user set one), `disabled: true`.
    Copilot,
    /// Cursor: `url`/`headers` without `type`, `enabled: false`.
    Cursor,
}

/// Reads a JSON config file, or `{}` when the file does not exist.
pub(crate) fn read_json(path: &Path) -> Result<Value> {
    match std::fs::read_to_string(path) {
        Ok(content) => serde_json::from_str(&content)
            .map_err(|e| anyhow!("Failed to parse {} as JSON: {e}", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::Object(Map::new())),
        Err(e) => Err(anyhow!("Failed to read {}: {e}", path.display())),
    }
}

/// [`read_json`] for a file about to be edited: its root must be an object.
///
/// A root that parses but is not an object (`[]`, a bare string) used to reach
/// `value["key"] = ...`, which panics inside the MCP server process.
pub(crate) fn load_object(path: &Path) -> Result<Value> {
    let value = read_json(path)?;
    if !value.is_object() {
        return Err(anyhow!(
            "Expected a JSON object at the root of {}, found {}; refusing to overwrite it",
            path.display(),
            json_kind(&value)
        ));
    }
    Ok(value)
}

/// Serializes `config` and writes it through
/// [`crate::adapters::utils::write_config`]: atomic, backed up, and a no-op
/// when nothing changed. Returns whether the file was written.
///
/// MCP configs carry `env` and `headers` secrets, so a newly created file is
/// private (`0o600`).
pub(crate) fn write_json_config(path: &Path, config: &Value) -> Result<bool> {
    let json = serde_json::to_string_pretty(config)?;
    crate::adapters::utils::write_config(path, json.as_bytes(), true)
        .map_err(|e| anyhow!("Failed to write {}: {e}", path.display()))
}

/// The strings in the array at `entry[key]`; anything else is left out.
pub(crate) fn strings_at(entry: &Value, key: &str) -> Vec<String> {
    let items = entry.get(key).and_then(Value::as_array);
    items
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str().map(String::from))
        .collect()
}

/// The string values of the object at `entry[key]`, or `None` when it is not
/// an object.
pub(crate) fn string_table_at(entry: &Value, key: &str) -> Option<HashMap<String, String>> {
    let table = entry.get(key)?.as_object()?;
    Some(
        table
            .iter()
            .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
            .collect(),
    )
}

/// Whether a server entry lacks `disabled: true`.
pub(crate) fn is_enabled(entry: &Value) -> bool {
    !entry
        .get("disabled")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// The preferences of a JSON config: its top-level `model`.
pub(crate) fn read_preferences(path: &Path) -> Result<Preferences> {
    Ok(Preferences {
        model: read_json(path)?
            .get("model")
            .and_then(Value::as_str)
            .map(String::from),
    })
}

/// Sets the top-level `model` key of a JSON config, leaving every other key
/// as it was.
///
/// With no model to set the file is not touched at all: it used to be
/// re-serialized (and created when missing) on every sync.
pub(crate) fn write_model(path: &Path, model: Option<&str>) -> Result<WriteReport> {
    let mut report = WriteReport::default();
    let Some(model) = model else {
        return Ok(report);
    };
    let mut config = load_object(path)?;
    if config.get("model").and_then(Value::as_str) == Some(model) {
        report.skipped.push(SkipReason::Unchanged {
            item: "model".to_string(),
        });
        return Ok(report);
    }
    config
        .as_object_mut()
        .expect("load_object returns an object")
        .insert("model".into(), Value::from(model));
    write_json_config(path, &config)?;
    report.written += 1;
    Ok(report)
}

fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "a boolean",
        Value::Number(_) => "a number",
        Value::String(_) => "a string",
        Value::Array(_) => "an array",
        Value::Object(_) => "an object",
    }
}

/// Encodes one server in `dialect`.
pub(crate) fn encode_server(server: &McpServer, dialect: Dialect) -> Map<String, Value> {
    let mut entry = Map::new();
    match server.transport {
        McpTransport::Http => {
            if dialect != Dialect::Cursor {
                entry.insert("type".into(), Value::from("http"));
            }
            if let Some(url) = &server.url {
                entry.insert("url".into(), Value::from(url.as_str()));
            }
            if let Some(headers) = &server.headers {
                entry.insert("headers".into(), string_map(headers));
            }
        }
        McpTransport::Stdio => {
            if dialect == Dialect::Copilot {
                entry.insert("type".into(), Value::from("local"));
            }
            entry.insert("command".into(), Value::from(server.command.as_str()));
            if !server.args.is_empty() {
                entry.insert("args".into(), Value::from(server.args.clone()));
            }
            if !server.env.is_empty() {
                entry.insert("env".into(), string_map(&server.env));
            }
        }
    }
    if !server.enabled {
        match dialect {
            Dialect::Cursor => entry.insert("enabled".into(), Value::Bool(false)),
            _ => entry.insert("disabled".into(), Value::Bool(true)),
        };
    }
    if !server.allowed_tools.is_empty() {
        entry.insert(
            "allowedTools".into(),
            Value::from(server.allowed_tools.clone()),
        );
    }
    if !server.disabled_tools.is_empty() {
        entry.insert(
            "disabledTools".into(),
            Value::from(server.disabled_tools.clone()),
        );
    }
    entry
}

/// The entry sync writes for `server` in Copilot's `mcp-config.json` when the
/// file has none, for a caller that registers a server there itself.
pub fn copilot_server_entry(server: &McpServer) -> Value {
    let mut entry = encode_server(server, Dialect::Copilot);
    allow_all_tools(&mut entry);
    Value::Object(entry)
}

/// Copilot's form writes `*` when no tools are picked; the user's own list
/// wins.
fn allow_all_tools(entry: &mut Map<String, Value>) {
    entry
        .entry("tools")
        .or_insert_with(|| Value::from(vec!["*"]));
}

/// Reads the servers under `key` of the JSON file at `path`; a missing file
/// or key has none.
///
/// An entry that does not fit (a numeric `env` value, an `sse` endpoint,
/// neither `command` nor `url`) is skipped with a warning rather than failing
/// every server: sync carries only stdio and http.
pub(crate) fn read_servers_at(path: &Path, key: &str) -> Result<HashMap<String, McpServer>> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(e) => return Err(anyhow!("Failed to read {}: {e}", path.display())),
    };
    let document: Value = serde_json::from_str(&text)
        .map_err(|e| anyhow!("Failed to parse {} as JSON: {e}", path.display()))?;
    let entries = match document.get(key) {
        None => return Ok(HashMap::new()),
        Some(Value::Object(entries)) => entries,
        Some(_) => return Err(anyhow!("`{key}` in {} is not an object", path.display())),
    };
    let mut servers = HashMap::new();
    for (name, entry) in entries {
        match decode_server(name, entry) {
            Ok(server) => {
                servers.insert(name.clone(), server);
            }
            Err(reason) => tracing::warn!(
                server = %name,
                path = %path.display(),
                %reason,
                "Skipping MCP entry sync cannot carry"
            ),
        }
    }
    Ok(servers)
}

/// The entries under `key` of `document` that [`read_servers_at`] skips,
/// with why. A writer must not merge over one: the target would read it as
/// absent, and the merge would replace the settings sync cannot carry.
pub(crate) fn undecodable_servers(document: &Value, key: &str) -> Vec<(String, String)> {
    let Some(Value::Object(entries)) = document.get(key) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|(name, entry)| Some((name.clone(), decode_server(name, entry).err()?)))
        .collect()
}

fn decode_server(name: &str, entry: &Value) -> std::result::Result<McpServer, String> {
    let fields = entry
        .as_object()
        .ok_or_else(|| format!("it is {}, not an object", json_kind(entry)))?;
    if fields.get("type").and_then(Value::as_str) == Some("sse") {
        return Err("sync carries only stdio and http servers, not `sse`".to_string());
    }
    let command = fields.get("command").and_then(Value::as_str);
    let url = fields.get("url").and_then(Value::as_str);
    if command.is_none() && url.is_none() {
        return Err("it has neither a `command` nor a `url` string".to_string());
    }
    let list = |key: &str| -> std::result::Result<Vec<String>, String> {
        let not_strings = || format!("`{key}` is not a list of strings");
        match fields.get(key) {
            None => Ok(Vec::new()),
            Some(Value::Array(items)) => items
                .iter()
                .map(|item| item.as_str().map(str::to_string).ok_or_else(not_strings))
                .collect(),
            Some(_) => Err(not_strings()),
        }
    };
    let strings = |key: &str| -> std::result::Result<Option<HashMap<String, String>>, String> {
        let not_strings = || format!("`{key}` is not an object of strings");
        match fields.get(key) {
            None => Ok(None),
            Some(Value::Object(map)) => map
                .iter()
                .map(|(k, v)| Ok((k.clone(), v.as_str().ok_or_else(not_strings)?.to_string())))
                .collect::<std::result::Result<HashMap<_, _>, String>>()
                .map(Some),
            Some(_) => Err(not_strings()),
        }
    };
    let enabled = fields.get("disabled") != Some(&Value::Bool(true))
        && fields.get("enabled") != Some(&Value::Bool(false));
    Ok(McpServer {
        name: name.to_string(),
        transport: if url.is_some() {
            McpTransport::Http
        } else {
            McpTransport::Stdio
        },
        command: command.unwrap_or_default().to_string(),
        args: list("args")?,
        env: strings("env")?.unwrap_or_default(),
        url: url.map(str::to_string),
        headers: strings("headers")?,
        enabled,
        allowed_tools: list("allowedTools")?,
        disabled_tools: list("disabledTools")?,
    })
}

fn string_map(map: &HashMap<String, String>) -> Value {
    let mut sorted: Vec<_> = map.iter().collect();
    sorted.sort();
    Value::Object(
        sorted
            .into_iter()
            .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
            .collect(),
    )
}

/// Merges `servers` into `config.mcpServers` by name.
///
/// Source servers are inserted or updated; servers only the target has are
/// kept, and so are unknown keys inside an updated entry. A server the target
/// Returns the report; `config` is changed in place and the caller decides
/// whether to write it.
pub(crate) fn merge_servers(
    config: &mut Value,
    servers: &HashMap<String, McpServer>,
    dialect: Dialect,
    target_name: &str,
) -> Result<WriteReport> {
    merge_servers_at(config, "mcpServers", servers, dialect, target_name)
}

/// [`merge_servers`] for a tool that keeps its servers under `servers_key`.
pub(crate) fn merge_servers_at(
    config: &mut Value,
    servers_key: &str,
    servers: &HashMap<String, McpServer>,
    dialect: Dialect,
    target_name: &str,
) -> Result<WriteReport> {
    let mut report = WriteReport::default();
    let root = config
        .as_object_mut()
        .ok_or_else(|| anyhow!("MCP config root is not a JSON object"))?;
    let existing = root
        .entry(servers_key)
        .or_insert_with(|| Value::Object(Map::new()));
    if !existing.is_object() {
        return Err(anyhow!(
            "`{servers_key}` in the {target_name} config is {}, not an object; refusing to replace it",
            json_kind(existing)
        ));
    }
    let map = existing.as_object_mut().expect("checked above");

    let mut names: Vec<_> = servers.keys().collect();
    names.sort();
    for name in names {
        let server = &servers[name];
        let encoded = encode_server(server, dialect);
        let mut merged = match map.get(name) {
            Some(Value::Object(current)) => current.clone(),
            _ => Map::new(),
        };
        for key in MANAGED_KEYS {
            merged.remove(*key);
        }
        merged.extend(encoded);
        if dialect == Dialect::Copilot {
            allow_all_tools(&mut merged);
        }
        let merged = Value::Object(merged);
        if map.get(name) == Some(&merged) {
            report
                .skipped
                .push(SkipReason::Unchanged { item: name.clone() });
        } else {
            map.insert(name.clone(), merged);
            report.written += 1;
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stdio(name: &str, command: &str) -> McpServer {
        McpServer {
            name: name.to_string(),
            transport: McpTransport::Stdio,
            command: command.to_string(),
            args: Vec::new(),
            env: HashMap::new(),
            url: None,
            headers: None,
            enabled: true,
            allowed_tools: Vec::new(),
            disabled_tools: Vec::new(),
        }
    }

    #[test]
    fn merge_keeps_target_only_servers_and_unknown_fields() {
        let mut config = serde_json::json!({
            "theme": "dark",
            "mcpServers": {
                "a": {"command": "a-bin"},
                "c": {"command": "old", "timeout": 30}
            }
        });
        let servers = HashMap::from([("c".to_string(), stdio("c", "new"))]);

        let report = merge_servers(&mut config, &servers, Dialect::Claude, "claude").unwrap();

        assert_eq!(report.written, 1);
        assert_eq!(config["theme"], "dark");
        assert_eq!(config["mcpServers"]["a"]["command"], "a-bin");
        assert_eq!(config["mcpServers"]["c"]["command"], "new");
        assert_eq!(config["mcpServers"]["c"]["timeout"], 30);
    }

    #[test]
    fn merge_with_no_source_servers_changes_nothing() {
        let mut config = serde_json::json!({"mcpServers": {"a": {"command": "a"}}});
        let before = config.clone();
        merge_servers(&mut config, &HashMap::new(), Dialect::Copilot, "copilot").unwrap();
        assert_eq!(config, before);
    }

    /// An HTTP server used to be encoded with an empty command for targets
    /// that left out `type`; each dialect now spells it with a `url`.
    #[test]
    fn http_servers_are_encoded_with_their_url_in_every_dialect() {
        let mut http = stdio("remote", "");
        http.transport = McpTransport::Http;
        http.url = Some("https://x/mcp".to_string());
        for dialect in [Dialect::Claude, Dialect::Copilot, Dialect::Cursor] {
            let entry = encode_server(&http, dialect);
            assert_eq!(entry["url"], "https://x/mcp");
            assert!(entry.get("command").is_none());
        }
    }

    #[test]
    fn unchanged_servers_are_reported_unchanged() {
        let mut config = serde_json::json!({"mcpServers": {"a": {"command": "a"}}});
        let servers = HashMap::from([("a".to_string(), stdio("a", "a"))]);
        let report = merge_servers(&mut config, &servers, Dialect::Claude, "claude").unwrap();
        assert_eq!(report.written, 0);
        assert!(matches!(report.skipped[0], SkipReason::Unchanged { .. }));
    }

    #[test]
    fn load_object_rejects_a_non_object_root() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.json");
        std::fs::write(&path, "[]").unwrap();
        let err = load_object(&path).unwrap_err().to_string();
        assert!(err.contains("Expected a JSON object"), "{err}");
    }

    #[test]
    fn load_object_defaults_a_missing_file_to_an_empty_object() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            load_object(&dir.path().join("none.json")).unwrap(),
            serde_json::json!({})
        );
    }

    /// Rewrites used to alphabetize the user's keys, churning dotfile repos.
    #[test]
    fn model_rewrite_keeps_the_users_key_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{\n  \"z\": 1,\n  \"a\": 2,\n  \"m\": 3\n}").unwrap();

        write_model(&path, Some("opus")).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        let keys: Vec<&str> = ["\"z\"", "\"a\"", "\"m\"", "\"model\""]
            .into_iter()
            .filter(|k| text.contains(k))
            .collect();
        assert_eq!(keys.len(), 4, "{text}");
        let positions: Vec<usize> = keys.iter().map(|k| text.find(k).unwrap()).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "{text}");
    }
}
