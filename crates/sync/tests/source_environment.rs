//! Settings the environment gives a sync: which Claude home is read and which
//! plugins are left out.

use skrills_sync::{create_source_adapter, excluded_plugins, AgentAdapter, Platform, SyncParams};
use skrills_test_utils::{env_guard, set_env_var};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn put(path: &Path, body: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

/// A Claude home at `root` whose items are all named `name`.
fn claude_home(root: &Path, name: &str) {
    let body = format!("---\nname: {name}\ndescription: d\n---\nbody\n");
    put(&root.join(format!("skills/{name}/SKILL.md")), &body);
    put(&root.join(format!("commands/{name}.md")), &body);
    put(&root.join(format!("agents/{name}.md")), &body);
}

fn mcp_config(name: &str) -> String {
    format!(r#"{{"mcpServers": {{"{name}": {{"command": "srv"}}}}}}"#)
}

fn source() -> Box<dyn AgentAdapter> {
    create_source_adapter(Platform::Claude, &SyncParams::default()).unwrap()
}

fn mcp_names(source: &dyn AgentAdapter) -> Vec<String> {
    source.read_mcp_servers().unwrap().into_keys().collect()
}

fn item_names(source: &dyn AgentAdapter) -> [String; 3] {
    [
        source.read_skills().unwrap(),
        source.read_commands(false).unwrap(),
        source.read_agents().unwrap(),
    ]
    .map(|items| {
        let names: Vec<_> = items.into_iter().map(|c| c.name).collect();
        names.join(",")
    })
}

/// `SKRILLS_MIRROR_SOURCE` moves what is copied, not the user's own
/// `~/.claude.json`, which is not part of a Claude home.
#[test]
fn a_mirror_source_moves_every_item_but_not_the_mcp_servers() {
    let _env = env_guard();
    let home = TempDir::new().unwrap();
    let _home = set_env_var("HOME", home.path().to_str());
    claude_home(&home.path().join(".claude"), "mine");
    put(&home.path().join(".claude.json"), &mcp_config("home"));

    for mirror in ["team/claude", "team/.claude"] {
        let mirror = home.path().join(mirror);
        claude_home(&mirror, "team");
        put(&mirror.join(".claude.json"), &mcp_config("inside"));
        put(
            &mirror.with_file_name(".claude.json"),
            &mcp_config("beside"),
        );
        let _mirror = set_env_var("SKRILLS_MIRROR_SOURCE", mirror.to_str());

        let source = source();

        assert_eq!(mcp_names(&*source), ["home"], "{}", mirror.display());
        assert_eq!(item_names(&*source), ["team", "team", "team"]);
        assert_eq!(source.config_root(), mirror);
    }
}

#[test]
fn an_unset_or_empty_mirror_source_reads_the_users_claude_home() {
    let _env = env_guard();
    let home = TempDir::new().unwrap();
    let _home = set_env_var("HOME", home.path().to_str());
    claude_home(&home.path().join(".claude"), "mine");
    put(&home.path().join(".claude.json"), &mcp_config("home"));

    for value in [None, Some("")] {
        let _mirror = set_env_var("SKRILLS_MIRROR_SOURCE", value);

        let source = source();

        assert_eq!(mcp_names(&*source), ["home"], "{value:?}");
        assert_eq!(item_names(&*source), ["mine", "mine", "mine"], "{value:?}");
    }
}

#[test]
fn excluded_plugins_are_a_trimmed_comma_separated_list() {
    let _env = env_guard();
    for (value, expected) in [
        (None, vec![]),
        (Some(""), vec![]),
        (Some(" phantom, scry ,,"), vec!["phantom", "scry"]),
    ] {
        let _var = set_env_var("SKRILLS_EXCLUDE_PLUGINS", value);
        assert_eq!(excluded_plugins(), expected, "{value:?}");
    }
}
