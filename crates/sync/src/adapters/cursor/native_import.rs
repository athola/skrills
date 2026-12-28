//! Which Claude Code plugins Cursor loads on its own.
//!
//! Cursor reads `$HOME/.claude/plugins/installed_plugins.json` and loads each
//! plugin with a user-scope record whose id `~/.claude/settings.json` sets to
//! `true` under `enabledPlugins`, straight from the recorded `installPath`.
//! A mirror of such a plugin under `~/.cursor/plugins/local` is a second copy,
//! and Cursor lists every one of its skills twice.

use std::collections::HashSet;
use std::path::Path;

/// The ids (`plugin@marketplace`) of the plugins Cursor imports from
/// `claude_dir`. A missing or unreadable file yields the empty set, as it
/// does for Cursor.
pub(super) fn imported_plugin_ids(claude_dir: &Path) -> HashSet<String> {
    imported_installs(claude_dir)
        .into_iter()
        .map(|(id, _)| id)
        .collect()
}

/// The skill directories of the plugins Cursor imports from `claude_dir`.
pub(super) fn imported_skill_dirs(claude_dir: &Path) -> Vec<std::path::PathBuf> {
    imported_installs(claude_dir)
        .into_iter()
        .flat_map(|(_, install)| walkdir::WalkDir::new(install))
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name() == "SKILL.md")
        .filter_map(|entry| entry.path().parent().map(Path::to_path_buf))
        .collect()
}

/// Each imported plugin's id with the `installPath` Cursor loads it from.
fn imported_installs(claude_dir: &Path) -> Vec<(String, std::path::PathBuf)> {
    let read = |path: &Path| -> Option<serde_json::Value> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    };
    let (Some(installed), Some(settings)) = (
        read(&claude_dir.join("plugins/installed_plugins.json")),
        read(&claude_dir.join("settings.json")),
    ) else {
        return Vec::new();
    };
    let Some(records) = installed.get("plugins").and_then(|p| p.as_object()) else {
        return Vec::new();
    };
    records
        .iter()
        .filter(|(id, _)| settings["enabledPlugins"][id.as_str()] == serde_json::Value::Bool(true))
        .filter_map(|(id, recs)| {
            recs.as_array().into_iter().flatten().find_map(|rec| {
                let dir = Path::new(rec["installPath"].as_str()?);
                (rec["scope"] == "user" && dir.is_dir()).then(|| (id.clone(), dir.to_path_buf()))
            })
        })
        .collect()
}

/// Dotted release numbers, ignoring a `-pre` or `+build` suffix; `None` for
/// a name such as a commit hash, which has no order.
fn release_numbers(name: &str) -> Option<Vec<u64>> {
    let core = name.split(['-', '+']).next()?;
    core.split('.').map(|part| part.parse().ok()).collect()
}

/// One action item naming each imported plugin whose recorded install is
/// older than another version in the plugin cache: Cursor shows the older
/// plugin.
pub(super) fn stale_install_notices(claude_dir: &Path) -> Vec<String> {
    let mut stale: Vec<String> = imported_installs(claude_dir)
        .into_iter()
        .filter_map(|(id, install)| {
            let recorded = install.file_name()?.to_str()?.to_owned();
            let recorded_key = release_numbers(&recorded)?;
            let newest = std::fs::read_dir(install.parent()?)
                .ok()?
                .filter_map(|entry| entry.ok())
                .filter(|entry| entry.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|entry| {
                    let name = entry.file_name().to_str()?.to_owned();
                    Some((release_numbers(&name)?, name))
                })
                .max()?;
            (newest.0 > recorded_key).then(|| format!("{id} {recorded} (cache: {})", newest.1))
        })
        .collect();
    if stale.is_empty() {
        return Vec::new();
    }
    stale.sort();
    vec![format!(
        "Cursor loads these plugins at the version ~/.claude/plugins/installed_plugins.json \
         records, older than the plugin cache holds, so it shows their older commands and \
         skills: {}. Run `claude plugin update <plugin@marketplace>` for each so the record \
         names the newer version.",
        stale.join(", ")
    )]
}

/// Removes `<dir>/<name>.md` for each of `items` whose bytes equal what
/// `render` writes for it now: that file is sync's own copy, and Cursor
/// already loads the item from Claude Code. A file that differs was edited
/// or put there by hand and stays, named in a warning. With `dry_run` the
/// files are only named.
pub(super) fn remove_matching_copies(
    root: &Path,
    dir: &Path,
    items: &[crate::common::Command],
    render: fn(&crate::common::Command, &mut crate::report::WriteReport) -> Option<Vec<u8>>,
    noun: &str,
    dry_run: bool,
) -> crate::report::WriteReport {
    let mut report = crate::report::WriteReport::default();
    let (mut removed, mut kept) = (Vec::new(), Vec::new());
    for item in items {
        let stem = crate::adapters::utils::sanitize_name_kebab(&item.name);
        let file = dir.join(format!("{stem}.md"));
        if stem.is_empty()
            || crate::adapters::utils::symlink_below(root, &file).is_some()
            || !std::fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file())
        {
            continue;
        }
        let mut scratch = crate::report::WriteReport::default();
        let ours = render(item, &mut scratch)
            .is_some_and(|bytes| std::fs::read(&file).is_ok_and(|on_disk| on_disk == bytes));
        if !ours {
            kept.push(file.display().to_string());
            continue;
        }
        if dry_run {
            removed.push(item.name.as_str());
            continue;
        }
        match crate::adapters::utils::remove_file(&file) {
            Ok(()) => removed.push(item.name.as_str()),
            Err(e) => report
                .warnings
                .push(format!("Could not remove {}: {e}", file.display())),
        }
    }
    if !removed.is_empty() {
        let verb = if dry_run { "Would remove" } else { "Removed" };
        report.warnings.push(format!(
            "{verb} {} {noun} cop(ies) of plugins Cursor loads from Claude Code: {}",
            removed.len(),
            removed.join(", ")
        ));
    }
    if !kept.is_empty() {
        report.warnings.push(format!(
            "Kept {} {noun} file(s) named after a plugin {noun} Cursor loads from Claude Code, \
             since sync did not write their current content: {}",
            kept.len(),
            kept.join(", ")
        ));
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// Lays out `installed_plugins.json` with one user-scope record per id
    /// (its install directory created) and `settings.json` with `enabled`.
    fn claude_home(records: &[(&str, &str)], enabled: &str) -> TempDir {
        let tmp = TempDir::new().unwrap();
        let mut plugins = serde_json::Map::new();
        for (id, scope) in records {
            let install = tmp.path().join("plugins/cache").join(id);
            std::fs::create_dir_all(&install).unwrap();
            plugins.insert(
                (*id).to_string(),
                serde_json::json!([{ "scope": scope, "installPath": install }]),
            );
        }
        let installed = serde_json::json!({ "version": 2, "plugins": plugins });
        std::fs::create_dir_all(tmp.path().join("plugins")).unwrap();
        std::fs::write(
            tmp.path().join("plugins/installed_plugins.json"),
            installed.to_string(),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("settings.json"),
            format!("{{\"enabledPlugins\": {enabled}}}"),
        )
        .unwrap();
        tmp
    }

    #[test]
    fn a_user_plugin_enabled_in_claude_settings_is_imported() {
        let home = claude_home(&[("pensive@night", "user")], r#"{"pensive@night": true}"#);

        assert_eq!(
            imported_plugin_ids(home.path()),
            HashSet::from(["pensive@night".to_string()])
        );
    }

    /// Cursor loads only ids set to `true`; an absent or `false` id stays out.
    #[test]
    fn a_plugin_not_enabled_in_claude_settings_is_not_imported() {
        let home = claude_home(
            &[("off@night", "user"), ("unlisted@night", "user")],
            r#"{"off@night": false}"#,
        );

        assert!(imported_plugin_ids(home.path()).is_empty());
    }

    /// A project-scope install loads only inside that project, not for the
    /// user-level skills sync writes.
    #[test]
    fn a_project_scope_install_is_not_imported() {
        let home = claude_home(&[("proj@night", "project")], r#"{"proj@night": true}"#);

        assert!(imported_plugin_ids(home.path()).is_empty());
    }

    /// Cursor cannot load a plugin whose recorded directory is gone, so the
    /// mirror is then the only copy and must stay.
    #[test]
    fn a_plugin_whose_install_directory_is_gone_is_not_imported() {
        let home = claude_home(&[("gone@night", "user")], r#"{"gone@night": true}"#);
        std::fs::remove_dir(home.path().join("plugins/cache/gone@night")).unwrap();

        assert!(imported_plugin_ids(home.path()).is_empty());
    }

    #[test]
    fn missing_or_unparseable_claude_files_import_nothing() {
        let empty = TempDir::new().unwrap();
        assert!(imported_plugin_ids(empty.path()).is_empty());

        let garbled = claude_home(&[("p@m", "user")], r#"{"p@m": true}"#);
        std::fs::write(garbled.path().join("settings.json"), "{not json").unwrap();
        assert!(imported_plugin_ids(garbled.path()).is_empty());
    }

    /// Cursor reads only the `plugins` object; a file without one names no
    /// plugin, even when settings enable some.
    #[test]
    fn an_install_record_file_without_a_plugins_object_imports_nothing() {
        let home = claude_home(&[("p@m", "user")], r#"{"p@m": true}"#);
        std::fs::write(
            home.path().join("plugins/installed_plugins.json"),
            r#"{"version": 2, "plugins": ["p@m"]}"#,
        )
        .unwrap();

        assert!(imported_plugin_ids(home.path()).is_empty());
    }

    /// A copy sync wrote but cannot delete is named, not counted as removed.
    #[cfg(unix)]
    #[test]
    fn a_copy_that_cannot_be_removed_is_named_in_a_warning() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let commands = tmp.path().join("commands");
        std::fs::create_dir_all(&commands).unwrap();
        std::fs::write(commands.join("p-cmd.md"), "body").unwrap();
        let cmd = crate::adapters::utils::test_helpers::make_command("p-cmd", "body");
        let render = |cmd: &crate::common::Command, _: &mut crate::report::WriteReport| {
            Some(cmd.content.clone())
        };
        std::fs::set_permissions(&commands, std::fs::Permissions::from_mode(0o555)).unwrap();

        let report =
            remove_matching_copies(tmp.path(), &commands, &[cmd], render, "command", false);

        std::fs::set_permissions(&commands, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(commands.join("p-cmd.md").exists());
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.starts_with("Could not remove") && w.contains("p-cmd.md")),
            "{:?}",
            report.warnings
        );
        assert!(
            !report.warnings.iter().any(|w| w.starts_with("Removed")),
            "{:?}",
            report.warnings
        );
    }

    /// `p@m` installed and enabled at `recorded`, with `others` beside it in
    /// the cache.
    fn versioned_home(recorded: &str, others: &[&str]) -> TempDir {
        let tmp = TempDir::new().unwrap();
        let plugin = tmp.path().join("plugins/cache/m/p");
        for version in std::iter::once(&recorded).chain(others) {
            std::fs::create_dir_all(plugin.join(version)).unwrap();
        }
        std::fs::write(
            tmp.path().join("plugins/installed_plugins.json"),
            serde_json::json!({"version": 2, "plugins": {"p@m": [
                {"scope": "user", "installPath": plugin.join(recorded)}
            ]}})
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            tmp.path().join("settings.json"),
            r#"{"enabledPlugins": {"p@m": true}}"#,
        )
        .unwrap();
        tmp
    }

    /// Cursor loads the recorded version, so a record left at 1.9.20 while
    /// the cache holds 1.10.5 showed old commands and skills in Cursor.
    #[test]
    fn a_recorded_install_older_than_the_cache_is_named() {
        let home = versioned_home("1.9.20", &["1.10.5", "1.10.4"]);

        let notices = stale_install_notices(home.path());

        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(
            notices[0].contains("p@m")
                && notices[0].contains("1.9.20")
                && notices[0].contains("1.10.5"),
            "{notices:?}"
        );
    }

    #[test]
    fn a_recorded_install_at_the_newest_version_needs_nothing() {
        let home = versioned_home("1.10.5", &["1.9.20"]);

        assert!(stale_install_notices(home.path()).is_empty());
    }

    /// Commit-hash directories have no order, so they never make a record
    /// look old.
    #[test]
    fn hash_named_versions_are_not_compared() {
        let home = versioned_home("41f619d61b99", &["921c90ff926e"]);
        assert!(stale_install_notices(home.path()).is_empty());

        let home = versioned_home("1.0.0", &["921c90ff926e"]);
        assert!(stale_install_notices(home.path()).is_empty());
    }
}
