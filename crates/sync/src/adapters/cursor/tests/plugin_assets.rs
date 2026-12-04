//! Writing plugin assets into the mirror, and pruning stale mirrors.

use super::*;

/// GIVEN a plugin_name containing path traversal components
/// WHEN write_plugin_assets is called
/// THEN the manifest is written inside plugins/local/ (traversal stripped)
#[test]
fn plugin_assets_path_traversal_sanitized() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let malicious = PluginAsset::new(
        "../../tmp/evil".to_string(),
        "shady".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        b"{\"name\": \"evil\"}".to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[malicious]).unwrap();

    assert_eq!(report.written, 1);
    // The traversal components are stripped, file lands inside plugins/local/
    assert!(
        !tmp.path().join("tmp/evil").exists(),
        "Path traversal must not escape plugins/local/"
    );
    // The sanitized name should be under plugins/local/
    let local_dir = tmp.path().join("plugins/local");
    assert!(local_dir.exists(), "plugins/local should exist");
}

/// Runtime files (scripts, binaries) land under the plugin directory so
/// skills that shell out to them resolve at their documented relative path.
#[test]
fn plugin_assets_writes_script_to_local_plugin_dir() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let script = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper.py"),
        b"# helper\n".to_vec(),
        false,
    );

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), script])
        .unwrap();

    assert_eq!(report.written, 2, "Manifest and script should be written");
    let expected = tmp.path().join("plugins/local/my-plugin/scripts/helper.py");
    assert_eq!(
        std::fs::read(&expected).unwrap(),
        b"# helper\n".to_vec(),
        "Script should exist with source content at {}",
        expected.display()
    );
}

/// A file the mirror cannot write (here: a read-only plugin directory) is
/// skipped with a warning naming it, and the sync itself does not fail.
#[cfg(unix)]
#[test]
fn plugin_assets_skip_an_asset_that_cannot_be_written() {
    use crate::common::PluginAsset;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin")])
        .unwrap();
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");
    let script = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper.py"),
        b"# helper\n".to_vec(),
        false,
    );
    std::fs::set_permissions(&plugin_dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let outcome = adapter.write_plugin_assets(&[plugin_manifest("my-plugin"), script]);

    std::fs::set_permissions(&plugin_dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    let report = outcome.unwrap();
    assert!(
        report.warnings.iter().any(|w| w
            .starts_with("Skipped plugin asset my-plugin/scripts/helper.py: ")
            && !w.contains("conflicting")),
        "{:?}",
        report.warnings
    );
    assert!(!plugin_dir.join("scripts/helper.py").exists());
}

/// Skill bodies reach Cursor through the plugin mirror. The orchestrator drops
/// the plugin skills from the flat `~/.cursor/skills` copy when the batch is a
/// full mirror, so this is the path that carries them then.
#[test]
fn plugin_assets_writes_skill_body_to_local_plugin_dir() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let skill = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("skills/deep-work/SKILL.md"),
        b"---\nname: deep-work\n---\nbody\n".to_vec(),
        false,
    );

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), skill])
        .unwrap();

    assert_eq!(report.written, 2, "Manifest and skill should be written");
    assert!(
        tmp.path()
            .join("plugins/local/my-plugin/skills/deep-work/SKILL.md")
            .exists(),
        "Skill body should exist under the plugin's skills directory"
    );
}

/// A second run with identical content must not rewrite files, otherwise every
/// sync churns thousands of mtimes.
#[test]
fn plugin_assets_skips_unchanged_asset() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let asset = || {
        PluginAsset::new(
            "my-plugin".to_string(),
            "market".to_string(),
            "1.0.0".to_string(),
            std::path::PathBuf::from("scripts/helper.py"),
            b"# helper\n".to_vec(),
            false,
        )
    };

    adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), asset()])
        .unwrap();
    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), asset()])
        .unwrap();

    assert_eq!(report.written, 0, "Unchanged asset should not be rewritten");
    assert!(
        report
            .skipped
            .iter()
            .any(|reason| matches!(reason, crate::report::SkipReason::Unchanged { .. })),
        "Unchanged asset should be reported as skipped, got: {:?}",
        report.skipped
    );
}

/// Cursor reads its manifest from `.cursor-plugin/`; the Claude-named
/// directory must not survive the copy or Cursor sees two manifests.
#[test]
fn plugin_assets_rewrites_claude_plugin_dir_to_cursor_plugin() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let manifest = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        b"{\"name\": \"my-plugin\"}".to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[manifest]).unwrap();

    assert_eq!(report.written, 1, "Manifest should be written once");
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");
    assert!(
        plugin_dir.join(".cursor-plugin/plugin.json").exists(),
        "Manifest should land in .cursor-plugin/"
    );
    assert!(
        !plugin_dir.join(".claude-plugin").exists(),
        "Claude-named manifest directory should not be copied verbatim"
    );
}

/// A relative path escaping the plugin directory is refused, not written
/// somewhere else under the user's home.
#[test]
fn plugin_assets_relative_path_traversal_refused() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let escaping = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("../../evil.sh"),
        b"rm -rf /\n".to_vec(),
        false,
    );

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), escaping])
        .unwrap();

    assert_eq!(report.written, 1, "Only the manifest should be written");
    assert!(
        !tmp.path().join("evil.sh").exists() && !tmp.path().join("plugins/evil.sh").exists(),
        "Escaping asset must not land outside the plugin directory"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("evil.sh") && w.contains("my-plugin")),
        "The refusal must be reported, not silently skipped: {:?}",
        report.warnings
    );
}

/// Executable assets stay executable, otherwise skills that invoke them
/// fail with a permission error on Cursor's side.
#[cfg(unix)]
#[test]
fn plugin_assets_preserve_executable_bit() {
    use crate::common::PluginAsset;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let binary = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("bin/runner"),
        b"#!/bin/sh\n".to_vec(),
        true,
    );

    adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), binary])
        .unwrap();

    let mode = std::fs::metadata(tmp.path().join("plugins/local/my-plugin/bin/runner"))
        .unwrap()
        .permissions()
        .mode();
    assert!(
        mode & 0o111 != 0,
        "Executable asset should keep its executable bit, mode was {:o}",
        mode
    );
}

/// A valid `.claude-plugin/plugin.json` asset is written to
/// `plugins/local/<plugin>/.cursor-plugin/plugin.json`.
#[test]
fn plugin_assets_writes_manifest_to_local() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let manifest = PluginAsset::new(
        "good-plugin".to_string(),
        "legit-market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        b"{\"name\": \"good-plugin\"}".to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[manifest]).unwrap();

    assert_eq!(report.written, 1, "Manifest should be written");
    let expected = tmp
        .path()
        .join("plugins/local/good-plugin/.cursor-plugin/plugin.json");
    assert!(expected.exists(), "Manifest should exist at local path");
}

/// GIVEN a previously synced plugin directory exists in plugins/local
/// WHEN write_plugin_assets is called with a new set that excludes it
/// THEN the stale plugin directory is pruned
#[test]
fn plugin_assets_prunes_stale_plugin_directories() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");

    // Pre-create a stale plugin from a prior sync, marked as skrills-managed
    let stale = local_dir.join("old-plugin/.cursor-plugin");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("plugin.json"), b"{\"name\": \"old-plugin\"}").unwrap();
    mark_as_mirrored(&local_dir.join("old-plugin"));

    // Sync only the new plugin
    let asset = PluginAsset::new(
        "new-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        b"{\"name\": \"new-plugin\"}".to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[asset]).unwrap();

    assert_eq!(report.written, 1);
    // New plugin exists
    assert!(local_dir
        .join("new-plugin/.cursor-plugin/plugin.json")
        .exists());
    // Old plugin is removed
    assert!(
        !local_dir.join("old-plugin").exists(),
        "Stale old-plugin should be pruned"
    );
}

/// GIVEN an unchanged manifest already on disk
/// WHEN write_plugin_assets is called with the same content
/// THEN the write is skipped but stale plugins are still pruned
#[test]
fn plugin_assets_prune_preserves_current_when_unchanged() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");

    // Pre-create the current plugin manifest (simulating a prior sync)
    let current = local_dir.join("current-plugin/.cursor-plugin");
    std::fs::create_dir_all(&current).unwrap();
    let content = b"{\"name\": \"current-plugin\"}";
    std::fs::write(current.join("plugin.json"), content).unwrap();

    // Also create a stale plugin that a previous sync mirrored
    let stale = local_dir.join("removed-plugin/.cursor-plugin");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("plugin.json"), b"{\"name\": \"removed\"}").unwrap();
    mark_as_mirrored(&local_dir.join("removed-plugin"));

    // Sync same content, should be skipped (unchanged) but stale should be pruned
    let asset = PluginAsset::new(
        "current-plugin".to_string(),
        "market".to_string(),
        "2.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        content.to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[asset]).unwrap();

    // Content unchanged, so nothing written
    assert_eq!(report.written, 0);
    // Current plugin preserved
    assert!(
        current.join("plugin.json").exists(),
        "Current plugin should be preserved"
    );
    // Stale plugin pruned
    assert!(
        !local_dir.join("removed-plugin").exists(),
        "Stale removed-plugin should be pruned even when current is unchanged"
    );
}

/// GIVEN multiple plugins are synced
/// WHEN each has a corresponding manifest
/// THEN only plugins not in the current set are pruned
#[test]
fn plugin_assets_prune_multiple_plugins_independently() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");

    // Pre-create stale plugins
    let stale_a = local_dir.join("stale-a/.cursor-plugin");
    let stale_b = local_dir.join("stale-b/.cursor-plugin");
    std::fs::create_dir_all(&stale_a).unwrap();
    std::fs::create_dir_all(&stale_b).unwrap();
    std::fs::write(stale_a.join("plugin.json"), b"{\"name\": \"stale-a\"}").unwrap();
    std::fs::write(stale_b.join("plugin.json"), b"{\"name\": \"stale-b\"}").unwrap();
    mark_as_mirrored(&local_dir.join("stale-a"));
    mark_as_mirrored(&local_dir.join("stale-b"));

    let assets = vec![
        PluginAsset::new(
            "plugin-a".to_string(),
            "market".to_string(),
            "2.0.0".to_string(),
            std::path::PathBuf::from(".claude-plugin/plugin.json"),
            b"{\"name\": \"plugin-a\"}".to_vec(),
            false,
        ),
        PluginAsset::new(
            "plugin-b".to_string(),
            "market".to_string(),
            "1.0.0".to_string(),
            std::path::PathBuf::from(".claude-plugin/plugin.json"),
            b"{\"name\": \"plugin-b\"}".to_vec(),
            false,
        ),
    ];

    let report = adapter.write_plugin_assets(&assets).unwrap();

    assert_eq!(report.written, 2);
    // New plugins exist
    assert!(local_dir
        .join("plugin-a/.cursor-plugin/plugin.json")
        .exists());
    assert!(local_dir
        .join("plugin-b/.cursor-plugin/plugin.json")
        .exists());
    // Stale plugins pruned
    assert!(
        !local_dir.join("stale-a").exists(),
        "Stale stale-a should be pruned"
    );
    assert!(
        !local_dir.join("stale-b").exists(),
        "Stale stale-b should be pruned"
    );
}

/// GIVEN an empty asset list
/// WHEN write_plugin_assets is called
/// THEN no pruning occurs and existing directories are untouched
#[test]
fn plugin_assets_empty_list_does_not_prune() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local/some-plugin/.cursor-plugin");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::write(
        local_dir.join("plugin.json"),
        b"{\"name\": \"some-plugin\"}",
    )
    .unwrap();

    let report = adapter.write_plugin_assets(&[]).unwrap();

    assert_eq!(report.written, 0);
    assert!(
        report.warnings.is_empty(),
        "No warnings for empty asset list"
    );
    assert!(
        local_dir.join("plugin.json").exists(),
        "Existing files should be untouched"
    );
}

/// GIVEN a stale plugin directory exists in plugins/local
/// WHEN write_plugin_assets prunes it
/// THEN the report.warnings contains the pruned plugin name
#[test]
fn plugin_assets_prune_reports_warnings() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");

    // Pre-create a stale plugin that a previous sync mirrored
    let stale = local_dir.join("old-plugin/.cursor-plugin");
    std::fs::create_dir_all(&stale).unwrap();
    std::fs::write(stale.join("plugin.json"), b"{}").unwrap();
    mark_as_mirrored(&local_dir.join("old-plugin"));

    let asset = PluginAsset::new(
        "new-plugin".to_string(),
        "pub".to_string(),
        "0.2.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        b"{\"name\": \"new-plugin\"}".to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[asset]).unwrap();

    assert_eq!(report.written, 1);
    assert_eq!(report.warnings.len(), 1, "Should have 1 prune warning");
    assert!(
        report.warnings[0].contains("old-plugin"),
        "Warning should identify the pruned plugin, got: {}",
        report.warnings[0]
    );
}

/// GIVEN a non-directory file exists alongside plugin directories in plugins/local
/// WHEN pruning runs
/// THEN non-directory entries are not considered for pruning (no crash)
#[test]
fn plugin_assets_prune_ignores_non_directory_entries() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");
    std::fs::create_dir_all(&local_dir).unwrap();

    // Create a stray file alongside plugin directories
    std::fs::write(local_dir.join("README.md"), b"# notes").unwrap();

    let asset = PluginAsset::new(
        "myplugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        b"{\"name\": \"myplugin\"}".to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[asset]).unwrap();

    assert_eq!(report.written, 1);
    // The README file should survive, it's not a plugin directory so
    // remove_dir_all won't succeed on it, but the pruning loop should
    // not crash. (It will appear in warnings if remove_dir_all fails
    // on a file, but that's acceptable.)
    assert!(
        local_dir
            .join("myplugin/.cursor-plugin/plugin.json")
            .exists(),
        "Plugin manifest should be written"
    );
}
