//! Which directories the mirror owns: markers, adoption, symlinks and
//! the ledger.

use super::*;

/// `plugins/local/` is also where a Cursor user puts hand-made plugins, and a
/// mirror written before the marker existed must not be deleted either.
#[test]
fn plugin_assets_never_prunes_a_directory_without_the_mirror_marker() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");

    let handmade = local_dir.join("hand-made/.cursor-plugin");
    std::fs::create_dir_all(&handmade).unwrap();
    std::fs::write(handmade.join("plugin.json"), b"{\"name\": \"hand-made\"}").unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("mirrored")])
        .unwrap();

    assert!(
        handmade.join("plugin.json").exists(),
        "an unmarked directory must survive, warnings were {:?}",
        report.warnings
    );
}

/// The marker is what makes a mirror prunable later, so every plugin this run
/// mirrored has to carry one.
#[test]
fn plugin_assets_marks_every_mirrored_plugin_so_a_later_run_can_prune_it() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");

    adapter
        .write_plugin_assets(&[plugin_manifest("first"), plugin_manifest("second")])
        .unwrap();
    assert!(local_dir.join("first").join(super::MIRROR_MARKER).exists());
    assert!(local_dir.join("second").join(super::MIRROR_MARKER).exists());

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("first")])
        .unwrap();

    assert!(
        !local_dir.join("second").exists(),
        "a marked mirror that left the batch should be pruned, warnings were {:?}",
        report.warnings
    );
    assert!(local_dir.join("first/.cursor-plugin/plugin.json").exists());
}

/// A dry run has to name what would be deleted before it happens, and delete
/// nothing itself.
#[test]
fn preview_plugin_assets_lists_prune_targets_without_touching_disk() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");

    adapter
        .write_plugin_assets(&[plugin_manifest("stays"), plugin_manifest("goes")])
        .unwrap();

    let report = adapter
        .preview_plugin_assets(&[plugin_manifest("stays")])
        .unwrap();

    assert_eq!(report.written, 1, "the batch holds one asset");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("Would prune") && w.contains("goes")),
        "the preview must name the prune target: {:?}",
        report.warnings
    );
    assert!(
        local_dir.join("goes/.cursor-plugin/plugin.json").exists(),
        "a preview must not delete anything"
    );
}

/// A hand-made Cursor plugin can share its directory name with a Claude plugin.
/// The mirror then writes into a directory skrills never marked, and the sweep
/// used to delete every file there that the Claude plugin does not ship, which
/// is all of the user's own work.
#[test]
fn plugin_assets_never_sweeps_files_from_an_unmarked_directory() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/shared-name");

    std::fs::create_dir_all(plugin_dir.join("skills/mine")).unwrap();
    std::fs::write(plugin_dir.join("skills/mine/SKILL.md"), b"# Mine\n").unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("shared-name")])
        .unwrap();

    assert!(
        plugin_dir.join("skills/mine/SKILL.md").exists(),
        "a file in an unmarked directory must survive, warnings were {:?}",
        report.warnings
    );
    assert!(
        !plugin_dir.join(super::MIRROR_MARKER).exists(),
        "a directory holding files the plugin does not ship must not be adopted, \
         or the next run would sweep them"
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("shared-name")),
        "the user must be told the directory was left unmanaged: {:?}",
        report.warnings
    );
}

/// A mirror written before the marker existed holds exactly what the plugin
/// ships, so it is adopted on its first complete mirror and prunable after.
#[test]
fn plugin_assets_adopts_an_unmarked_mirror_holding_only_plugin_files() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/legacy");

    std::fs::create_dir_all(plugin_dir.join(".cursor-plugin")).unwrap();
    std::fs::write(
        plugin_dir.join(".cursor-plugin/plugin.json"),
        b"{\"name\": \"old\"}",
    )
    .unwrap();

    adapter
        .write_plugin_assets(&[plugin_manifest("legacy")])
        .unwrap();

    assert!(plugin_dir.join(super::MIRROR_MARKER).exists());
}

/// A plugin refused this run (here: a name collision) is still installed, so
/// its existing mirror must survive the prune that the rest of the batch runs.
#[test]
fn plugin_assets_does_not_prune_the_mirror_of_a_plugin_refused_this_run() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let local_dir = tmp.path().join("plugins/local");
    mark_as_mirrored(&local_dir.join("myplugin"));
    std::fs::write(local_dir.join("myplugin/keep.txt"), b"keep").unwrap();

    let batch = [
        plugin_manifest("my.plugin"),
        plugin_manifest("myplugin"),
        plugin_manifest("unaffected"),
    ];
    let preview = adapter.preview_plugin_assets(&batch).unwrap();
    assert!(
        !preview.warnings.iter().any(|w| w.contains("prune")),
        "a dry run must not announce pruning a refused plugin: {:?}",
        preview.warnings
    );

    let report = adapter.write_plugin_assets(&batch).unwrap();
    assert!(
        local_dir.join("myplugin/keep.txt").exists(),
        "the refused plugin's mirror was pruned, warnings were {:?}",
        report.warnings
    );
}

/// An unmarked directory holding the user's own files is not ours. The
/// ownership check used to run after the writes, so the user's file at a path
/// the plugin also ships was already overwritten by then.
#[test]
fn plugin_assets_writes_nothing_into_an_unmarked_directory_holding_user_files() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/mine");
    std::fs::create_dir_all(plugin_dir.join("scripts")).unwrap();
    std::fs::write(plugin_dir.join("scripts/helper.py"), b"# mine\n").unwrap();
    std::fs::write(plugin_dir.join("notes.md"), b"my notes\n").unwrap();

    let helper = PluginAsset::new(
        "mine".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper.py"),
        b"# upstream\n".to_vec(),
        false,
    );
    let report = adapter
        .write_plugin_assets(&[plugin_manifest("mine"), helper])
        .unwrap();

    assert_eq!(
        std::fs::read(plugin_dir.join("scripts/helper.py")).unwrap(),
        b"# mine\n",
        "the user's file was overwritten, warnings were {:?}",
        report.warnings
    );
    assert!(!plugin_dir.join(".cursor-plugin").exists());
    assert!(!plugin_dir.join(super::MIRROR_MARKER).exists());
    assert_eq!(report.written, 0);
}

/// Clearing a conflicting path deletes whatever sits there. In a directory
/// skrills does not own, that is the user's data.
#[test]
fn plugin_assets_never_removes_a_directory_inside_an_unmarked_plugin_dir() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/mine");
    std::fs::create_dir_all(plugin_dir.join(".cursor-plugin")).unwrap();
    std::fs::write(plugin_dir.join(".cursor-plugin/plugin.json"), b"{}").unwrap();
    std::fs::create_dir_all(plugin_dir.join("scripts/helper")).unwrap();
    std::fs::write(plugin_dir.join("scripts/helper/data.txt"), b"mine\n").unwrap();

    let helper = PluginAsset::new(
        "mine".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("scripts/helper"),
        b"#!/bin/sh\n".to_vec(),
        false,
    );
    let report = adapter.write_plugin_assets(&[helper]).unwrap();

    assert!(
        plugin_dir.join("scripts/helper/data.txt").exists(),
        "the user's directory was removed, warnings were {:?}",
        report.warnings
    );
}

/// A subtree the walk cannot read may hold the user's files; counting it as
/// empty adopted the directory, and the next run swept it.
#[cfg(unix)]
#[test]
fn plugin_assets_does_not_adopt_an_unmarked_directory_it_cannot_fully_read() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/mine");
    let private = plugin_dir.join("private");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(private.join("secret.txt"), b"mine\n").unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read_dir(&private).is_ok() {
        std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o755)).unwrap();
        return; // running as root: permissions do not apply
    }

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("mine")])
        .unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(
        !plugin_dir.join(super::MIRROR_MARKER).exists(),
        "an unreadable subtree must count as foreign, warnings were {:?}",
        report.warnings
    );
}

/// `write_skills` creates a plugin directory of its own for a plugin-origin
/// skill. A later full mirror of the same plugin must be able to take it over
/// even when the skill folder names differ, rather than refusing it as a
/// directory the user made.
#[test]
fn plugin_assets_takes_over_a_plugin_dir_that_write_skills_created() {
    use crate::common::PluginAsset;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let mut skill = make_skill_with_frontmatter("Deep_Work");
    skill.plugin_origin = Some(crate::common::PluginOrigin {
        plugin_name: "my-plugin".to_string(),
        publisher: "market".to_string(),
        version: "1.0.0".to_string(),
    });
    super::skills::write_skills(tmp.path(), &[skill]).unwrap();
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");
    assert!(plugin_dir.join(".cursor-plugin/plugin.json").exists());

    let shipped = PluginAsset::new(
        "my-plugin".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("skills/Deep_Work/SKILL.md"),
        b"---\nname: Deep_Work\ndescription: d\n---\nbody\n".to_vec(),
        false,
    );
    let report = adapter
        .write_plugin_assets(&[plugin_manifest("my-plugin"), shipped])
        .unwrap();

    assert!(
        plugin_dir.join("skills/Deep_Work/SKILL.md").exists(),
        "the full mirror was refused, warnings were {:?}",
        report.warnings
    );
    assert!(plugin_dir.join(super::MIRROR_MARKER).exists());
}

/// `atomic_write` resolves a symlink and replaces its target, so a link
/// planted at `.skrills-mirror` had the file it points to overwritten with
/// the marker on every sync.
#[cfg(unix)]
#[test]
fn plugin_assets_does_not_write_the_marker_through_a_symlink() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, b"precious").unwrap();
    let plugin_dir = tmp.path().join("plugins/local/linked");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::os::unix::fs::symlink(&outside, plugin_dir.join(super::MIRROR_MARKER)).unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("linked")])
        .unwrap();

    assert_eq!(
        std::fs::read(&outside).unwrap(),
        b"precious",
        "warnings were {:?}",
        report.warnings
    );
}

/// A plugin that ships a file at the marker's path makes the symlinked marker
/// count as one of its own files, so the directory is adopted and the marker
/// step itself has to refuse the link.
#[cfg(unix)]
#[test]
fn plugin_assets_warns_and_leaves_the_target_when_an_adopted_dir_has_a_symlinked_marker() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, b"precious").unwrap();
    let plugin_dir = tmp.path().join("plugins/local/linked");
    std::fs::create_dir_all(&plugin_dir).unwrap();
    std::os::unix::fs::symlink(&outside, plugin_dir.join(super::MIRROR_MARKER)).unwrap();
    let shipped_marker = crate::common::PluginAsset::new(
        "linked".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(super::MIRROR_MARKER),
        b"from the plugin".to_vec(),
        false,
    );

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("linked"), shipped_marker])
        .unwrap();

    assert_eq!(std::fs::read(&outside).unwrap(), b"precious");
    assert!(
        report.warnings.iter().any(|w| w.contains(&format!(
            "plugins/local/linked/{} is a symlink",
            super::MIRROR_MARKER
        ))),
        "warnings were {:?}",
        report.warnings
    );
}

#[cfg(unix)]
#[test]
fn plugin_assets_warns_and_leaves_the_target_when_a_skill_marker_is_a_symlink() {
    use crate::adapters::utils::SYNCED_MARKER;

    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let outside = tmp.path().join("outside.txt");
    std::fs::write(&outside, b"precious").unwrap();
    let plugin_dir = tmp.path().join("plugins/local/my-plugin");
    mark_as_mirrored(&plugin_dir);
    let skill_dir = plugin_dir.join("skills/alpha");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::os::unix::fs::symlink(&outside, skill_dir.join(SYNCED_MARKER)).unwrap();

    let report = adapter
        .write_plugin_assets(&[
            plugin_manifest("my-plugin"),
            plugin_skill("my-plugin", "alpha"),
        ])
        .unwrap();

    assert_eq!(std::fs::read(&outside).unwrap(), b"precious");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("is a symlink, so the skill directory")),
        "warnings were {:?}",
        report.warnings
    );
}

/// A symlinked `plugins/local` entry (a dev checkout) is the user's, even
/// when its target carries a marker from an earlier mirror.
#[cfg(unix)]
#[test]
fn plugin_assets_never_prunes_a_symlinked_plugin_entry() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let checkout = tmp.path().join("checkout");
    mark_as_mirrored(&checkout);
    let local_dir = tmp.path().join("plugins/local");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::os::unix::fs::symlink(&checkout, local_dir.join("dev")).unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("other")])
        .unwrap();

    assert!(
        std::fs::symlink_metadata(local_dir.join("dev")).is_ok(),
        "the link was pruned, warnings were {:?}",
        report.warnings
    );
}

/// memory-palace hooks write session files into their own mirror. The sweep
/// removed every file the new batch lacked, so an upgrade deleted them.
#[test]
fn plugin_assets_sweep_keeps_files_the_mirror_never_wrote() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/p");
    adapter
        .write_plugin_assets(&[plugin_manifest("p"), shipped("p", "skills/old/SKILL.md")])
        .unwrap();
    std::fs::create_dir_all(plugin_dir.join("data/sessions")).unwrap();
    std::fs::write(plugin_dir.join("data/sessions/s.json"), b"{}").unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("p")])
        .unwrap();

    assert!(
        !plugin_dir.join("skills/old").exists(),
        "{:?}",
        report.warnings
    );
    assert!(
        plugin_dir.join("data/sessions/s.json").exists(),
        "{:?}",
        report.warnings
    );
}

#[test]
fn plugin_assets_keep_versions_keeps_files_a_newer_version_dropped() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let old = tmp.path().join("plugins/local/p/skills/old/SKILL.md");
    adapter
        .write_plugin_assets(&[plugin_manifest("p"), shipped("p", "skills/old/SKILL.md")])
        .unwrap();

    let keep = crate::adapters::MirrorOptions {
        keep_versions: true,
    };
    adapter
        .write_plugin_assets_with(&[plugin_manifest("p")], &keep)
        .unwrap();
    assert!(old.exists(), "--keep-versions must keep the dropped file");

    adapter
        .write_plugin_assets(&[plugin_manifest("p")])
        .unwrap();
    assert!(!old.exists(), "a later default sync must still remove it");
}

/// Mirrors written before the marker existed hold files of older plugin
/// versions, so the foreign-file check refused them and they never got the
/// latest version.
#[test]
fn plugin_assets_adopts_a_legacy_mirror_whose_manifest_names_the_plugin() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let plugin_dir = tmp.path().join("plugins/local/legacy");
    std::fs::create_dir_all(plugin_dir.join(".cursor-plugin")).unwrap();
    std::fs::write(
        plugin_dir.join(".cursor-plugin/plugin.json"),
        b"{\"name\": \"legacy\", \"version\": \"0.9.0\"}",
    )
    .unwrap();
    std::fs::write(plugin_dir.join("leftover.md"), b"from 0.9.0\n").unwrap();

    adapter
        .write_plugin_assets(&[
            plugin_manifest("legacy"),
            shipped("legacy", "scripts/run.sh"),
        ])
        .unwrap();
    assert!(plugin_dir.join("scripts/run.sh").exists());
    assert!(plugin_dir.join(super::MIRROR_MARKER).exists());

    adapter
        .write_plugin_assets(&[plugin_manifest("legacy")])
        .unwrap();
    assert!(
        !plugin_dir.join("scripts/run.sh").exists(),
        "dropped upstream"
    );
    assert!(
        plugin_dir.join("leftover.md").exists(),
        "never written by sync"
    );
}

#[test]
fn plugin_assets_prune_keeps_files_a_ledgered_mirror_never_wrote() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let gone = tmp.path().join("plugins/local/gone");
    adapter
        .write_plugin_assets(&[plugin_manifest("gone"), plugin_manifest("stays")])
        .unwrap();
    std::fs::write(gone.join("notes.md"), b"mine\n").unwrap();

    adapter
        .write_plugin_assets(&[plugin_manifest("stays")])
        .unwrap();

    assert!(!gone.join(".cursor-plugin/plugin.json").exists());
    assert!(gone.join("notes.md").exists());
}
