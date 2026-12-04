//! Config-registered adapters: the `~/.skrills/adapters/<name>.toml` schema,
//! its validation, and a sync into and out of a custom layout.

use skrills_sync::adapters::traits::AgentAdapter;
use skrills_sync::{
    adapters_dir, create_endpoint_adapter, load_adapter_files, sync_between_endpoints,
    sync_between_endpoints_with_decider, AdapterConfig, ConfigAdapter, ConfigProblem, Decision,
    ItemChange, Platform, SkipReason, SyncEndpoint, SyncParams,
};
use std::fs;
use std::path::Path;
use std::sync::Arc;

const WINDSURF: &str = r#"
name = "windsurf"
root = "~/.windsurf"
skills_dir = "skills"
commands_dir = "workflows"
agents_dir = "agents"
instructions_file = "rules.md"

[mcp]
path = "mcp_config.json"
servers_key = "mcpServers"
"#;

fn put(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn parse(toml: &str, home: &Path) -> Result<AdapterConfig, Vec<ConfigProblem>> {
    AdapterConfig::from_toml(toml, home)
}

fn problems(toml: &str, home: &Path) -> Vec<ConfigProblem> {
    parse(toml, home).expect_err("config should be rejected")
}

fn write_adapter_file(home: &Path, file: &str, body: &str) {
    put(&adapters_dir(home).join(file), body);
}

fn claude() -> SyncEndpoint {
    SyncEndpoint::Builtin(Platform::Claude)
}

mod adapter;
mod containment;
mod end_to_end;
mod registry;
mod schema;
