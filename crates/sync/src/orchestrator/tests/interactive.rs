//! Interactive syncs that ask before each write.

use super::*;

fn tree_of(root: &std::path::Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .filter(|entry| entry.file_name() != SYNC_LOCK_FILE)
        .map(|entry| {
            let relative = entry.path().strip_prefix(root).unwrap().to_path_buf();
            (relative, fs::read(entry.path()).unwrap())
        })
        .collect()
}

/// Syncs the seeded plugin root into a Cursor target that still holds a
/// legacy flat copy of the plugin skill, interactively.
fn interactive_mirror_sync(
    answer: impl Fn(&crate::decision::ItemChange) -> crate::decision::Decision + Send + Sync + 'static,
) -> (tempfile::TempDir, SyncReport) {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    seed_claude_root_with_plugin_and_local_skill(src_dir.path());
    let flat = tgt_dir.path().join("skills/deep-work");
    fs::create_dir_all(&flat).unwrap();
    fs::write(flat.join("SKILL.md"), "Old description\n# Deep work\n").unwrap();

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(src_dir.path().to_path_buf()),
        crate::adapters::CursorAdapter::with_root(tgt_dir.path().to_path_buf()),
    )
    .with_kill_switch_marker(None)
    .with_decider(deciding(answer))
    .sync(&SyncParams {
        interactive: true,
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        full_plugin_mirror: true,
        ..Default::default()
    })
    .unwrap();
    (tgt_dir, report)
}

#[test]
fn rejecting_everything_keeps_the_plugin_mirror_and_the_flat_copy_it_would_replace() {
    let before = {
        let probe = tempdir().unwrap();
        let flat = probe.path().join("skills/deep-work");
        fs::create_dir_all(&flat).unwrap();
        fs::write(flat.join("SKILL.md"), "Old description\n# Deep work\n").unwrap();
        tree_of(probe.path())
    };

    let (tgt_dir, report) = interactive_mirror_sync(|_| crate::decision::Decision::Reject);

    assert_eq!(tree_of(tgt_dir.path()), before);
    assert_eq!(report.plugin_assets.written, 0);
    assert!(report
        .plugin_assets
        .skipped
        .iter()
        .any(|r| matches!(r, SkipReason::Declined { item } if item == "plugin assets")));
}

#[test]
fn rejecting_only_the_mirror_keeps_the_flat_copy_but_writes_what_was_accepted() {
    let (tgt_dir, _) = interactive_mirror_sync(|change| {
        if change.kind == ItemKind::PluginAssets {
            crate::decision::Decision::Reject
        } else {
            crate::decision::Decision::Accept
        }
    });

    assert!(tgt_dir.path().join("skills/deep-work/SKILL.md").exists());
    assert!(tgt_dir.path().join("skills/local-only/SKILL.md").exists());
    assert!(!tgt_dir.path().join("plugins").exists());
}

#[test]
fn accepting_the_mirror_removes_the_flat_copy_as_a_default_sync_does() {
    let (tgt_dir, report) = interactive_mirror_sync(|_| crate::decision::Decision::Accept);

    assert!(!tgt_dir.path().join("skills/deep-work").exists());
    assert!(tgt_dir
        .path()
        .join("plugins/local/my-plugin/skills/deep-work/SKILL.md")
        .exists());
    assert!(report.success, "{report:?}");
}

/// Hooks are rewritten into the target's JSON, so they are one question,
/// and a rejection must not reach the writer at all.
#[test]
fn rejecting_the_hooks_never_calls_the_hook_writer() {
    use crate::adapters::traits::{FieldSupport, MockAgentAdapter};
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("hooks")).unwrap();
    fs::write(src_dir.path().join("hooks/PreToolUse.md"), "echo hi").unwrap();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let record = asked.clone();

    let mut target = MockAgentAdapter::new();
    target
        .expect_plugins_loaded_natively()
        .returning(std::collections::HashSet::new);
    target.expect_name().return_const("mock".to_string());
    let root = tgt_dir.path().to_path_buf();
    target.expect_config_root().returning(move || root.clone());
    target.expect_write_support().returning(|| FieldSupport {
        hooks: true,
        ..FieldSupport::default()
    });
    target.expect_read_hooks().returning(|| Ok(Vec::new()));
    target
        .expect_decision_scope()
        .returning(|_| DecisionScope::WholeCategory);
    target.expect_write_hooks().times(0);

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(src_dir.path().to_path_buf()),
        target,
    )
    .with_kill_switch_marker(None)
    .with_decider(Arc::new(move |change: &crate::decision::ItemChange| {
        record.lock().unwrap().push(change.clone());
        Ok(crate::decision::Decision::Reject)
    }))
    .sync(&SyncParams {
        interactive: true,
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_hooks: true,
        sync_instructions: false,
        sync_plugin_assets: false,
        ..Default::default()
    })
    .unwrap();

    let asked = asked.lock().unwrap();
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert_eq!(asked[0].kind, ItemKind::Hook);
    assert_eq!(asked[0].diff, "PreToolUse");
    assert_eq!(report.hooks.written, 0);
    assert!(matches!(
        report.hooks.skipped.as_slice(),
        [SkipReason::Declined { item }] if item == "hooks"
    ));
}

#[test]
fn accepting_the_hooks_calls_the_hook_writer_once_with_all_of_them() {
    use crate::adapters::traits::{FieldSupport, MockAgentAdapter};
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    fs::create_dir_all(src_dir.path().join("hooks")).unwrap();
    fs::write(src_dir.path().join("hooks/PreToolUse.md"), "echo hi").unwrap();

    let mut target = MockAgentAdapter::new();
    target
        .expect_plugins_loaded_natively()
        .returning(std::collections::HashSet::new);
    target.expect_name().return_const("mock".to_string());
    let root = tgt_dir.path().to_path_buf();
    target.expect_config_root().returning(move || root.clone());
    target.expect_write_support().returning(|| FieldSupport {
        hooks: true,
        ..FieldSupport::default()
    });
    target.expect_read_hooks().returning(|| Ok(Vec::new()));
    target
        .expect_decision_scope()
        .returning(|_| DecisionScope::WholeCategory);
    target
        .expect_write_hooks()
        .times(1)
        .withf(|hooks| hooks.len() == 1 && hooks[0].name == "PreToolUse")
        .returning(|_| {
            Ok(WriteReport {
                written: 1,
                ..WriteReport::default()
            })
        });

    let report = SyncOrchestrator::new(
        ClaudeAdapter::with_root(src_dir.path().to_path_buf()),
        target,
    )
    .with_kill_switch_marker(None)
    .with_decider(deciding(|_| crate::decision::Decision::Accept))
    .sync(&SyncParams {
        interactive: true,
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        sync_agents: false,
        sync_hooks: true,
        sync_instructions: false,
        sync_plugin_assets: false,
        ..Default::default()
    })
    .unwrap();

    assert_eq!(report.hooks.written, 1);
}

#[test]
fn create_adapter_all_platforms() {
    // These only verify the adapter constructs; the actual root may not exist
    // on the test machine, but with_root tests cover that path.
    for platform in crate::Platform::ALL {
        assert_eq!(create_adapter(platform).unwrap().name(), platform.as_str());
    }
}
