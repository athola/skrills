//! Mirror layout as plugins change: file and directory swaps, skill
//! markers, dropped files and refused plugins.

use super::*;

/// A plugin upgrade can turn `scripts/helper` from a file into a directory.
/// `create_dir_all` then fails, and the abort used to discard the report for
/// everything already written and to fail again on every later sync.
#[test]
fn plugin_assets_replaces_a_file_where_a_directory_is_now_needed() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");
    // A mirror an earlier run wrote, so skrills owns what is in the way.
    mark_as_mirrored(&plugin_dir);
    std::fs::create_dir_all(plugin_dir.join("scripts")).unwrap();
    std::fs::write(plugin_dir.join("scripts/helper"), b"v1 was a file\n").unwrap();

    let upgraded = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "2.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper/main.py"),
        b"print('v2')\n".to_vec(),
        false,
    );

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), upgraded])
        .unwrap();

    assert_eq!(report.written, 2, "warnings were {:?}", report.warnings);
    assert_eq!(
        std::fs::read(plugin_dir.join("scripts/helper/main.py")).unwrap(),
        b"print('v2')\n".to_vec()
    );
}

/// The mirror image: a directory sits where the new version ships a file.
#[test]
fn plugin_assets_replaces_a_directory_where_a_file_is_now_needed() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");
    // A mirror an earlier run wrote, so skrills owns what is in the way.
    mark_as_mirrored(&plugin_dir);
    std::fs::create_dir_all(plugin_dir.join("scripts/helper")).unwrap();
    std::fs::write(plugin_dir.join("scripts/helper/main.py"), b"v1\n").unwrap();

    let downgraded = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "2.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper"),
        b"v2 is a file\n".to_vec(),
        false,
    );

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), downgraded])
        .unwrap();

    assert_eq!(report.written, 2, "warnings were {:?}", report.warnings);
    assert_eq!(
        std::fs::read(plugin_dir.join("scripts/helper")).unwrap(),
        b"v2 is a file\n".to_vec()
    );
}

/// `plugins/local/<name>` existing as a plain file is the user's doing, so the
/// writer says so and mirrors the rest of the batch instead of failing.
#[test]
fn plugin_assets_warns_instead_of_failing_when_the_plugin_dir_is_a_file() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::write(local_dir.join("blocked"), b"not a directory\n").unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("blocked"), plugin_manifest("fine")])
        .unwrap();

    assert_eq!(report.written, 1, "the other plugin should still mirror");
    assert!(local_dir.join("fine/.cursor-plugin/plugin.json").exists());
    assert_eq!(
        std::fs::read(local_dir.join("blocked")).unwrap(),
        b"not a directory\n".to_vec(),
        "the user's file must be left alone"
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("blocked")),
        "the refusal must be reported: {:?}",
        report.warnings
    );
}

/// The writer only ever added and overwrote, so a plugin upgrade that dropped a
/// skill left Cursor loading a skill that no longer exists upstream.
#[test]
fn plugin_assets_removes_files_the_plugin_no_longer_ships() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");

    let old_skill = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("skills/retired/SKILL.md"),
        b"# Retired\n".to_vec(),
        false,
    );
    adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), old_skill])
        .unwrap();
    assert!(plugin_dir.join("skills/retired/SKILL.md").exists());

    let new_skill = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "2.0.0".to_string(),
        std::path::PathBuf::from("skills/current/SKILL.md"),
        b"# Current\n".to_vec(),
        false,
    );
    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), new_skill])
        .unwrap();

    assert!(plugin_dir.join("skills/current/SKILL.md").exists());
    assert!(
        !plugin_dir.join("skills/retired").exists(),
        "the dropped skill should be gone, warnings were {:?}",
        report.warnings
    );
    assert!(
        plugin_dir.join(".cursor-plugin/plugin.json").exists(),
        "the manifest this run skipped as unchanged must survive the sweep"
    );
}

/// M21: a skill directory inside a mirrored plugin carries the same marker as
/// a flat skill copy, so cleanup can tell it from a skill the user made.
#[test]
fn plugin_assets_mark_each_mirrored_skill_directory() {
    use crate::adapters::utils::SYNCED_MARKER;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");

    let report = adapter
        .write_plugin_assets(&[
            plugin_manifest("my-plugin"),
            plugin_skill("my-plugin", "alpha"),
        ])
        .unwrap();

    let marker = std::fs::read_to_string(plugin_dir.join("skills/alpha").join(SYNCED_MARKER));
    assert!(marker.unwrap().contains("\nplugin=my-plugin\n"));
    assert!(
        !plugin_dir
            .join(".cursor-plugin")
            .join(SYNCED_MARKER)
            .exists(),
        "only skill directories are marked"
    );
    assert_eq!(report.written, 2, "the marker is not counted as an asset");
}

#[test]
fn plugin_assets_remirror_keeps_the_skill_marker_and_reports_unchanged() {
    use crate::adapters::utils::SYNCED_MARKER;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");
    let batch = [
        plugin_manifest("my-plugin"),
        plugin_skill("my-plugin", "alpha"),
    ];

    adapter.write_plugin_assets(&batch).unwrap();
    let report = adapter.write_plugin_assets(&batch).unwrap();

    assert!(plugin_dir
        .join("skills/alpha")
        .join(SYNCED_MARKER)
        .is_file());
    assert_eq!(report.written, 0);
    assert_eq!(report.skipped.len(), 2, "{:?}", report.skipped);
    assert!(
        !report.warnings.iter().any(|w| w.contains("Removed")),
        "the marker was swept: {:?}",
        report.warnings
    );

    let preview = adapter.preview_plugin_assets(&batch).unwrap();
    assert_eq!(preview.written, 2, "a preview counts assets, not markers");
}

#[test]
fn plugin_assets_remove_a_dropped_skill_directory_with_its_marker() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");

    adapter
        .write_plugin_assets(&[
            plugin_manifest("my-plugin"),
            plugin_skill("my-plugin", "alpha"),
            plugin_skill("my-plugin", "beta"),
        ])
        .unwrap();
    let report = adapter
        .write_plugin_assets(&[
            plugin_manifest("my-plugin"),
            plugin_skill("my-plugin", "alpha"),
        ])
        .unwrap();

    assert!(
        !plugin_dir.join("skills/beta").exists(),
        "{:?}",
        report.warnings
    );
    assert!(plugin_dir.join("skills/alpha/SKILL.md").is_file());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.starts_with("Removed 1 file(s)")),
        "only the dropped SKILL.md counts as removed: {:?}",
        report.warnings
    );
}

/// A partial batch (the `sync-skills` tool sends one) does not describe the
/// whole plugin, so it must not read an absent file as "upstream dropped it".
#[test]
fn plugin_assets_does_not_sweep_when_the_batch_carries_no_manifest() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");

    // A manifest already on disk, as `write_skills` leaves one.
    std::fs::create_dir_all(plugin_dir.join(".cursor-plugin")).unwrap();
    std::fs::write(
        plugin_dir.join(".cursor-plugin/plugin.json"),
        b"{\"name\": \"my-plugin\"}",
    )
    .unwrap();
    std::fs::create_dir_all(plugin_dir.join("skills/kept")).unwrap();
    std::fs::write(plugin_dir.join("skills/kept/SKILL.md"), b"# Kept\n").unwrap();

    let script = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper.py"),
        b"# helper\n".to_vec(),
        false,
    );
    let report = adapter.write_plugin_assets(&[script]).unwrap();

    assert_eq!(report.written, 1, "warnings were {:?}", report.warnings);
    assert!(
        plugin_dir.join("skills/kept/SKILL.md").exists(),
        "a supplementary batch must not sweep what it does not describe"
    );
}

/// `sanitize_name` strips dots and slashes, so `my.plugin` and `myplugin` both
/// resolve to `plugins/local/myplugin`. Merging their trees makes the on-disk
/// winner flip every run, so the batch is refused instead.
#[test]
fn plugin_assets_refuses_two_plugins_that_map_to_one_directory() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let report = adapter
        .write_plugin_assets(&[
            plugin_manifest("my.plugin"),
            plugin_manifest("myplugin"),
            plugin_manifest("unaffected"),
        ])
        .unwrap();

    assert_eq!(report.written, 1, "only the unambiguous plugin is mirrored");
    assert!(!tmp.path().join("plugins/local/myplugin").exists());
    assert!(tmp.path().join("plugins/local/unaffected").exists());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("my.plugin") && w.contains("myplugin")),
        "the refusal must name both plugins: {:?}",
        report.warnings
    );
}

/// The content hash covers bytes only, so a file that stopped being executable
/// upstream used to keep `0o755` forever.
#[cfg(unix)]
#[test]
fn plugin_assets_clears_the_exec_bit_when_upstream_dropped_it() {
    use crate::common::PluginAsset;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let dest = tmp.path().join("plugins/local/my-plugin/bin/runner");

    let asset = |executable| {
        PluginAsset::new(
            "my-plugin".to_string(),
            "market".to_string(),
            "1.0.0".to_string(),
            std::path::PathBuf::from("bin/runner"),
            b"#!/bin/sh\n".to_vec(),
            executable,
        )
    };

    adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), asset(true)])
        .unwrap();
    assert!(
        std::fs::metadata(&dest).unwrap().permissions().mode() & 0o111 != 0,
        "the first write should set the bit"
    );

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), asset(false)])
        .unwrap();

    let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
    assert_eq!(
        mode & 0o111,
        0,
        "the bit should be cleared although the bytes did not change, mode was {mode:o}, \
         report {report:?}"
    );
}

/// The directory used to be created before the containment check, so a batch
/// whose assets were all refused still left an empty directory behind, and the
/// prune loop then treated it as an installed plugin.
#[test]
fn plugin_assets_creates_no_directory_for_a_fully_refused_plugin() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let escaping = PluginAsset::new(
        "no-manifest".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper.py"),
        b"# helper\n".to_vec(),
        false,
    );

    let report = adapter.write_plugin_assets(&[escaping]).unwrap();

    assert_eq!(report.written, 0);
    assert!(
        !tmp.path().join("plugins/local/no-manifest").exists(),
        "a refused plugin must not leave a directory behind"
    );
}

/// Containment is resolved against the canonicalized plugin directory, so a
/// symlink planted at `plugins/local/<p>` would redirect the mirror out of
/// `~/.cursor`.
#[cfg(unix)]
#[test]
fn plugin_assets_refuses_a_symlinked_plugin_directory() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");
    std::fs::create_dir_all(&local_dir).unwrap();
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, local_dir.join("hijacked")).unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("hijacked")])
        .unwrap();

    assert_eq!(report.written, 0);
    assert!(
        !outside.join(".cursor-plugin").exists(),
        "the write must not follow the symlink"
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("symlink")),
        "the refusal must be reported: {:?}",
        report.warnings
    );
}

/// A name made only of characters the sanitizer strips would write straight
/// into `plugins/local/` itself.
#[test]
fn plugin_assets_skips_a_plugin_name_that_sanitizes_to_nothing() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("...")])
        .unwrap();

    assert_eq!(report.written, 0);
    assert!(
        !tmp.path().join("plugins/local/.cursor-plugin").exists(),
        "nothing should be written into plugins/local itself"
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("empty")),
        "the refusal must be reported: {:?}",
        report.warnings
    );
}
