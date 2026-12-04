use super::*;
use crate::adapters::{ClaudeAdapter, CodexAdapter};
use std::fs;
use tempfile::tempdir;

mod conflicts;
mod interactive;
mod older_copies;
mod phases;
mod plugins;
mod snapshots;
mod sync_basics;

/// Seeds a Claude root with one plugin-cache skill and one skill that has
/// no plugin origin, plus the plugin manifest the full mirror needs.
fn seed_claude_root_with_plugin_and_local_skill(root: &std::path::Path) {
    let local = root.join("skills/local-only");
    fs::create_dir_all(&local).unwrap();
    fs::write(
        local.join("SKILL.md"),
        "---\nname: local-only\ndescription: Not from a plugin\n---\n# Local\n",
    )
    .unwrap();

    let version_dir = root.join("plugins/cache/market/my-plugin/1.0.0");
    let plugin_skill = version_dir.join("skills/deep-work");
    fs::create_dir_all(&plugin_skill).unwrap();
    fs::write(
        plugin_skill.join("SKILL.md"),
        "---\nname: deep-work\ndescription: From a plugin\n---\n# Deep work\n",
    )
    .unwrap();
    let manifest_dir = version_dir.join(".claude-plugin");
    fs::create_dir_all(&manifest_dir).unwrap();
    fs::write(
        manifest_dir.join("plugin.json"),
        "{\"name\": \"my-plugin\", \"version\": \"1.0.0\"}\n",
    )
    .unwrap();
}

fn deciding(
    answer: impl Fn(&crate::decision::ItemChange) -> crate::decision::Decision + Send + Sync + 'static,
) -> Arc<dyn ItemDecider> {
    Arc::new(move |change: &crate::decision::ItemChange| Ok(answer(change)))
}

/// A Claude source and target, commands only, with a state root and
/// optionally a snapshot root, for the baseline and warning tests.
struct Ledgered {
    source: tempfile::TempDir,
    target: tempfile::TempDir,
    state: tempfile::TempDir,
}

impl Ledgered {
    fn new() -> Self {
        Self {
            source: tempdir().unwrap(),
            target: tempdir().unwrap(),
            state: tempdir().unwrap(),
        }
    }

    fn put(root: &std::path::Path, relative: &str, body: &str) {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, body).unwrap();
    }

    fn sync(&self, snapshots: Option<std::path::PathBuf>) -> SyncReport {
        SyncOrchestrator::new(
            ClaudeAdapter::with_root(self.source.path().to_path_buf()),
            ClaudeAdapter::with_root(self.target.path().to_path_buf()),
        )
        .with_kill_switch_marker(None)
        .with_state_root(Some(self.state.path().to_path_buf()))
        .with_snapshot_root(snapshots)
        .sync(&commands_only())
        .unwrap()
    }

    fn baseline_path(&self) -> std::path::PathBuf {
        let key = crate::conflict::target_key("claude", self.target.path());
        self.state.path().join(format!("{key}.json"))
    }

    /// `names` synced once at "v1", then edited on both sides.
    fn in_conflict(names: &[&str]) -> Self {
        let rig = Self::new();
        for name in names {
            Self::put(rig.source.path(), &format!("commands/{name}.md"), "# v1\n");
        }
        assert!(rig.sync(None).success);
        for name in names {
            Self::put(rig.source.path(), &format!("commands/{name}.md"), "# v2\n");
            Self::put(
                rig.target.path(),
                &format!("commands/{name}.md"),
                "# mine\n",
            );
        }
        rig
    }
}

fn commands_only() -> SyncParams {
    SyncParams {
        sync_skills: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_plugin_assets: false,
        ..Default::default()
    }
}
