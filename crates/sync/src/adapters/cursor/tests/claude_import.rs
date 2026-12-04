//! Plugins Cursor loads from Claude Code itself.

use super::*;

/// Cursor loads an enabled Claude Code plugin itself, so a mirror of it made
/// Cursor list every one of its skills twice.
#[test]
fn plugin_cursor_imports_from_claude_is_not_mirrored_and_its_old_mirror_goes() {
    let tmp = TempDir::new().unwrap();
    let local = tmp.path().join("cursor/plugins/local");
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_manifest("solo")])
        .unwrap();
    assert!(local.join("dup/.cursor-plugin/plugin.json").exists());

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_manifest("solo")])
        .unwrap();

    assert!(!local.join("dup").exists(), "{:?}", report.warnings);
    assert!(local.join("solo/.cursor-plugin/plugin.json").exists());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("dup") && w.contains("Cursor loads")),
        "the user must learn why dup left plugins/local: {:?}",
        report.warnings
    );
    assert!(
        !report
            .warnings
            .iter()
            .any(|w| w.contains("stale plugin: dup")),
        "dup is not stale, it is loaded from Claude Code: {:?}",
        report.warnings
    );
}

#[test]
fn old_mirror_of_an_imported_plugin_goes_even_when_every_plugin_is_imported() {
    let tmp = TempDir::new().unwrap();
    let local = tmp.path().join("cursor/plugins/local");
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    assert!(!local.join("dup").exists());
}

/// Only a directory sync marked as its own mirror may be removed; a user's
/// hand-made plugin that shares the name stays, and nothing is written in.
#[test]
fn unmarked_directory_named_after_an_imported_plugin_is_left_alone() {
    let tmp = TempDir::new().unwrap();
    let mine = tmp.path().join("cursor/plugins/local/dup");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("notes.md"), b"mine").unwrap();

    importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    assert!(mine.join("notes.md").exists());
    assert!(!mine.join(".cursor-plugin").exists());
}

#[test]
fn keep_versions_keeps_the_old_mirror_of_an_imported_plugin() {
    let tmp = TempDir::new().unwrap();
    let local = tmp.path().join("cursor/plugins/local");
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets_with(
            &[plugin_manifest("dup")],
            &crate::adapters::MirrorOptions {
                keep_versions: true,
            },
        )
        .unwrap();

    assert!(local.join("dup/.cursor-plugin/plugin.json").exists());
}

#[test]
fn preview_names_the_mirror_of_an_imported_plugin_without_removing_it() {
    let tmp = TempDir::new().unwrap();
    let local = tmp.path().join("cursor/plugins/local");
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_manifest("solo")])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .preview_plugin_assets(&[plugin_manifest("dup"), plugin_manifest("solo")])
        .unwrap();

    assert_eq!(report.written, 1, "only solo is still mirrored");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("Would") && w.contains("dup")),
        "{:?}",
        report.warnings
    );
    assert!(local.join("dup/.cursor-plugin/plugin.json").exists());
}

/// Lays out a plugin installed from Cursor's own marketplace.
fn cursor_marketplace_install(tmp: &TempDir, plugin: &str) -> std::path::PathBuf {
    let dir = tmp
        .path()
        .join("cursor/plugins/cache/cursor-public")
        .join(plugin);
    std::fs::create_dir_all(dir.join("0123abc/skills/brainstorming")).unwrap();
    dir
}

/// Sync cannot remove what Cursor's marketplace installed, so a plugin Cursor
/// also gets from Claude Code is handed to the user to resolve.
#[test]
fn plugin_also_installed_from_cursors_marketplace_is_named_as_action_needed() {
    let tmp = TempDir::new().unwrap();
    let installed = cursor_marketplace_install(&tmp, "superpowers");
    let adapter = importing_adapter(&tmp, &["superpowers@market"]);

    for report in [
        adapter
            .preview_plugin_assets(&[plugin_manifest("superpowers")])
            .unwrap(),
        adapter
            .write_plugin_assets(&[plugin_manifest("superpowers")])
            .unwrap(),
    ] {
        assert!(
            report
                .action_needed
                .iter()
                .any(|item| item.contains("superpowers")
                    && item.contains(&installed.display().to_string())),
            "{:?}",
            report.action_needed
        );
    }
    assert!(installed.exists(), "sync never touches Cursor's install");
}

#[test]
fn mirrored_plugin_also_installed_from_cursors_marketplace_is_named_too() {
    let tmp = TempDir::new().unwrap();
    cursor_marketplace_install(&tmp, "solo");

    let report = importing_adapter(&tmp, &[])
        .write_plugin_assets(&[plugin_manifest("solo")])
        .unwrap();

    assert!(
        report
            .action_needed
            .iter()
            .any(|item| item.contains("solo")),
        "{:?}",
        report.action_needed
    );
}

#[test]
fn plugin_with_no_cursor_marketplace_copy_needs_no_action() {
    let tmp = TempDir::new().unwrap();
    cursor_marketplace_install(&tmp, "other");

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_manifest("solo")])
        .unwrap();

    assert!(
        report.action_needed.is_empty(),
        "{:?}",
        report.action_needed
    );
}

/// Two marketplaces can ship plugins of one name. When Cursor imports one and
/// the other is mirrored, the directory holds the mirrored one and stays.
#[test]
fn mirror_of_a_same_named_plugin_from_another_marketplace_stays() {
    let tmp = TempDir::new().unwrap();
    let other = crate::common::PluginAsset::new(
        "dup".to_string(),
        "elsewhere".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from(".claude-plugin/plugin.json"),
        b"{\"name\": \"dup\"}".to_vec(),
        false,
    );

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup"), other])
        .unwrap();

    assert!(
        tmp.path()
            .join("cursor/plugins/local/dup/.cursor-plugin/plugin.json")
            .exists(),
        "{:?}",
        report.warnings
    );
}

/// A mirror from before the ledger can hold skills of older plugin versions
/// that the ledger never listed. They outlive the prune, and Cursor loads a
/// `plugins/local/<p>/skills/<s>/SKILL.md` with or without a manifest, so
/// each one beside the imported plugin is a duplicate only the user can
/// delete.
#[test]
fn skills_left_in_a_pruned_mirror_are_named_as_action_needed() {
    let tmp = TempDir::new().unwrap();
    let mirror = tmp.path().join("cursor/plugins/local/dup");
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();
    std::fs::create_dir_all(mirror.join("skills/old")).unwrap();
    std::fs::write(mirror.join("skills/old/SKILL.md"), b"# Old\n").unwrap();
    let adapter = importing_adapter(&tmp, &["dup@market"]);

    let preview = adapter
        .preview_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();
    let written = adapter
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    assert!(mirror.join("skills/old/SKILL.md").exists());
    for report in [preview, written] {
        assert!(
            report
                .action_needed
                .iter()
                .any(|item| item.contains(&mirror.join("skills/old").display().to_string())),
            "{:?}",
            report.action_needed
        );
    }
}

/// A preview runs before the prune, so the skills the ledger lists are still
/// on disk; only the unrecorded ones are the user's to delete.
#[test]
fn preview_does_not_name_skills_the_prune_will_remove() {
    let tmp = TempDir::new().unwrap();
    let skill = crate::common::PluginAsset::new(
        "dup".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("skills/kept/SKILL.md"),
        b"---\nname: kept\ndescription: K\n---\n".to_vec(),
        false,
    );
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup"), skill.clone()])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .preview_plugin_assets(&[plugin_manifest("dup"), skill])
        .unwrap();

    assert!(
        report.action_needed.is_empty(),
        "{:?}",
        report.action_needed
    );
}

/// The prune drops the marker, so a check that needs one went silent on the
/// next sync while Cursor kept loading the leftover skills.
#[test]
fn leftover_skills_are_named_again_on_the_next_sync() {
    let tmp = TempDir::new().unwrap();
    let mirror = tmp.path().join("cursor/plugins/local/dup");
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();
    std::fs::create_dir_all(mirror.join("skills/old")).unwrap();
    std::fs::write(mirror.join("skills/old/SKILL.md"), b"# Old\n").unwrap();
    let adapter = importing_adapter(&tmp, &["dup@market"]);
    let first = adapter
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    let second = adapter
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();
    let preview = adapter
        .preview_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    let old = mirror.join("skills/old").display().to_string();
    for report in [first, second, preview] {
        assert_eq!(
            report
                .action_needed
                .iter()
                .filter(|item| item.contains(&old))
                .count(),
            1,
            "{:?}",
            report.action_needed
        );
    }
}

/// A mirror `--keep-versions` keeps is still sync's own, so its recorded
/// skills are not the user's to delete.
#[test]
fn kept_mirror_of_an_imported_plugin_needs_no_action() {
    let tmp = TempDir::new().unwrap();
    let skill = crate::common::PluginAsset::new(
        "dup".to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("skills/kept/SKILL.md"),
        b"---\nname: kept\ndescription: K\n---\n".to_vec(),
        false,
    );
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup"), skill.clone()])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets_with(
            &[plugin_manifest("dup"), skill],
            &crate::adapters::MirrorOptions {
                keep_versions: true,
            },
        )
        .unwrap();

    assert!(
        report.action_needed.is_empty(),
        "{:?}",
        report.action_needed
    );
}

/// A command or agent shipped by plugin `p` from marketplace `market`.
fn plugin_item(name: &str, body: &str) -> Command {
    let mut item = make_command(name, body);
    item.plugin_origin = Some(crate::common::PluginOrigin {
        plugin_name: "p".to_string(),
        publisher: "market".to_string(),
        version: "1.0.0".to_string(),
    });
    item
}

const PLUGIN_COMMAND: &str = "---\ndescription: Review\n---\n# Review\n";
const PLUGIN_AGENT: &str = "---\nname: rev\ndescription: Reviews\ntools: Read\n---\nBody\n";

#[test]
fn cursor_reports_the_plugins_it_loads_from_claude_code() {
    let tmp = TempDir::new().unwrap();

    assert_eq!(
        importing_adapter(&tmp, &["p@market"]).plugins_loaded_natively(),
        std::collections::HashSet::from(["p@market".to_string()])
    );
    assert!(CursorAdapter::with_root(tmp.path().join("other"))
        .plugins_loaded_natively()
        .is_empty());
}

/// Sync used to copy a plugin's commands and agents into Cursor's flat
/// directories, beside the copies Cursor loads from Claude Code itself.
#[test]
fn flat_copies_sync_wrote_of_a_natively_loaded_plugin_are_removed() {
    let tmp = TempDir::new().unwrap();
    let adapter = importing_adapter(&tmp, &["p@market"]);
    let command = plugin_item("review", PLUGIN_COMMAND);
    let agent = plugin_item("rev", PLUGIN_AGENT);
    adapter
        .write_commands(std::slice::from_ref(&command))
        .unwrap();
    adapter.write_agents(std::slice::from_ref(&agent)).unwrap();
    let (command_file, agent_file) = (
        tmp.path().join("cursor/commands/review.md"),
        tmp.path().join("cursor/agents/rev.md"),
    );
    assert!(command_file.exists() && agent_file.exists());

    let commands = adapter
        .remove_copies_loaded_natively(crate::decision::ItemKind::Command, &[command], false)
        .unwrap();
    let agents = adapter
        .remove_copies_loaded_natively(crate::decision::ItemKind::Agent, &[agent], false)
        .unwrap();

    assert!(!command_file.exists(), "{:?}", commands.warnings);
    assert!(!agent_file.exists(), "{:?}", agents.warnings);
    assert!(commands.warnings.iter().any(|w| w.contains("review")));
    assert!(agents.warnings.iter().any(|w| w.contains("rev")));
}

/// A file that no longer holds what sync wrote was edited or put there by
/// hand (a newer command imported from a plugin's repo), so it stays.
#[test]
fn edited_flat_copy_of_a_natively_loaded_plugin_command_is_kept() {
    let tmp = TempDir::new().unwrap();
    let adapter = importing_adapter(&tmp, &["p@market"]);
    let command = plugin_item("review", PLUGIN_COMMAND);
    adapter
        .write_commands(std::slice::from_ref(&command))
        .unwrap();
    let file = tmp.path().join("cursor/commands/review.md");
    std::fs::write(&file, "# My newer review\n").unwrap();

    let report = adapter
        .remove_copies_loaded_natively(crate::decision::ItemKind::Command, &[command], false)
        .unwrap();

    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "# My newer review\n"
    );
    assert!(
        report.warnings.iter().any(|w| w.contains("review.md")),
        "the user should learn why it stayed: {:?}",
        report.warnings
    );
}

#[test]
fn dry_run_names_a_flat_copy_it_would_remove() {
    let tmp = TempDir::new().unwrap();
    let adapter = importing_adapter(&tmp, &["p@market"]);
    let command = plugin_item("review", PLUGIN_COMMAND);
    adapter
        .write_commands(std::slice::from_ref(&command))
        .unwrap();

    let report = adapter
        .remove_copies_loaded_natively(crate::decision::ItemKind::Command, &[command], true)
        .unwrap();

    assert!(tmp.path().join("cursor/commands/review.md").exists());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("Would remove") && w.contains("review")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn flat_copy_that_is_a_symlink_is_left_alone() {
    let tmp = TempDir::new().unwrap();
    let adapter = importing_adapter(&tmp, &["p@market"]);
    let command = plugin_item("review", PLUGIN_COMMAND);
    adapter
        .write_commands(std::slice::from_ref(&command))
        .unwrap();
    let file = tmp.path().join("cursor/commands/review.md");
    let real = tmp.path().join("elsewhere.md");
    std::fs::rename(&file, &real).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&real, &file).unwrap();
    #[cfg(not(unix))]
    return;

    adapter
        .remove_copies_loaded_natively(crate::decision::ItemKind::Command, &[command], false)
        .unwrap();

    assert!(std::fs::symlink_metadata(&file).is_ok());
    assert!(real.exists());
}

#[test]
fn plugin_sync_names_an_imported_plugin_whose_recorded_version_is_old() {
    let tmp = TempDir::new().unwrap();
    let claude = tmp.path().join("claude");
    let plugin = claude.join("plugins/cache/market/dup");
    std::fs::create_dir_all(plugin.join("1.9.20")).unwrap();
    std::fs::create_dir_all(plugin.join("1.10.5")).unwrap();
    std::fs::write(
        claude.join("plugins/installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": {"dup@market": [
            {"scope": "user", "installPath": plugin.join("1.9.20")}
        ]}})
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        claude.join("settings.json"),
        r#"{"enabledPlugins": {"dup@market": true}}"#,
    )
    .unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().join("cursor")).with_claude_dir(claude);

    for report in [
        adapter
            .preview_plugin_assets(&[plugin_manifest("dup")])
            .unwrap(),
        adapter
            .write_plugin_assets(&[plugin_manifest("dup")])
            .unwrap(),
    ] {
        assert!(
            report
                .action_needed
                .iter()
                .any(|item| item.contains("dup@market") && item.contains("1.10.5")),
            "{:?}",
            report.action_needed
        );
    }
}

/// Cursor reads the Claude Code home beside its own root unless the user
/// asks sync to copy every plugin, for a Cursor whose server flag turns
/// Claude plugin import off.
#[test]
fn the_claude_home_is_read_unless_copying_claude_plugins_is_asked_for() {
    let root = std::path::Path::new("/home/u/.cursor");
    let home = Some(std::path::PathBuf::from("/home/u/.claude"));

    assert_eq!(native_import_home(root, None), home);
    assert_eq!(native_import_home(root, Some("0")), home);
    assert_eq!(native_import_home(root, Some("1")), None);
    assert_eq!(native_import_home(root, Some("TRUE")), None);
}

#[test]
fn the_not_mirrored_notice_names_the_variable_that_copies_them_anyway() {
    let imported = std::collections::BTreeSet::from(["p@m".to_string()]);

    assert!(not_mirrored_notice(&imported).contains("SKRILLS_CURSOR_COPY_CLAUDE_PLUGINS=1"));
}

/// Only a folder holding a SKILL.md shows in Cursor's list, and a copy sync
/// wrote is removed rather than named.
#[test]
fn flat_copy_removal_names_only_hand_written_skills_cursor_lists() {
    let tmp = TempDir::new().unwrap();
    let skills = tmp.path().join("skills");
    for (folder, body) in [
        (
            "mine",
            Some("---\nname: mine\ndescription: Mine\n---\nBody\n"),
        ),
        ("legacy", Some("Old description\nBody\n")),
        ("empty", None),
    ] {
        std::fs::create_dir_all(skills.join(folder)).unwrap();
        if let Some(body) = body {
            std::fs::write(skills.join(folder).join("SKILL.md"), body).unwrap();
        }
    }
    let folders = ["mine", "legacy", "empty"].map(String::from);

    let report = skills::remove_flat_copies(tmp.path(), &folders, false);

    assert!(skills.join("mine/SKILL.md").exists());
    assert!(!skills.join("legacy").exists());
    assert_eq!(report.action_needed.len(), 1, "{:?}", report.action_needed);
    let item = &report.action_needed[0];
    assert!(item.contains("skills/mine"), "{item}");
    assert!(
        !item.contains("legacy") && !item.contains("empty"),
        "{item}"
    );
}

#[test]
fn flat_copy_removal_names_nothing_when_every_copy_is_its_own() {
    let tmp = TempDir::new().unwrap();
    let legacy = tmp.path().join("skills/legacy");
    std::fs::create_dir_all(&legacy).unwrap();
    std::fs::write(legacy.join("SKILL.md"), "Old description\nBody\n").unwrap();

    let report = skills::remove_flat_copies(tmp.path(), &["legacy".to_string()], true);

    assert!(
        report.action_needed.is_empty(),
        "{:?}",
        report.action_needed
    );
}
