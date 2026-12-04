//! Skill folders older skrills releases left in Cursor.

use super::*;

const NESTED: &str = "synced/org_user/docs";

/// `skills/<folder>/SKILL.md` holding `content`, with the sync marker when
/// `marked`.
fn skill_folder(root: &std::path::Path, folder: &str, content: &str, marked: bool) {
    let dir = root.join("skills").join(folder);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("SKILL.md"), content).unwrap();
    if marked {
        std::fs::write(dir.join(crate::adapters::utils::SYNCED_MARKER), b"").unwrap();
    }
}

fn remove_legacy(root: &std::path::Path, skills: &[(&str, &str)], dry_run: bool) -> WriteReport {
    let adapter = CursorAdapter::with_root(root.to_path_buf());
    let pairs: Vec<(String, String)> = skills
        .iter()
        .map(|(name, folder)| (name.to_string(), folder.to_string()))
        .collect();
    adapter
        .remove_legacy_skill_folders(&pairs, dry_run)
        .unwrap()
}

/// v0.9.0 named the folder `sanitize_name_kebab(name)` and stripped the
/// frontmatter; v0.8.2 used `sanitize_name`, which keeps the underscore.
#[test]
fn legacy_flattened_folders_from_released_builds_are_removed() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "docs", "---\nname: docs\n---\nBody\n", true);
    skill_folder(tmp.path(), "syncedorg-userdocs", "Body\n", false);
    skill_folder(tmp.path(), "syncedorg_userdocs", "Body\n", false);

    let report = remove_legacy(tmp.path(), &[(NESTED, "docs")], false);

    assert!(!tmp.path().join("skills/syncedorg-userdocs").exists());
    assert!(!tmp.path().join("skills/syncedorg_userdocs").exists());
    assert!(tmp.path().join("skills/docs/SKILL.md").is_file());
    assert!(
        report.warnings[0].contains("syncedorg-userdocs"),
        "{report:?}"
    );
}

/// A pre-release build kept the frontmatter, `name` set to the long folder,
/// and stashed the source frontmatter after the body as every Cursor copy does.
#[test]
fn legacy_folder_whose_frontmatter_names_it_is_removed() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "docs", "---\nname: docs\n---\nBody\n", true);
    let stashed =
        super::utils::stash_frontmatter("---\nname: syncedorg-userdocs\n---\nBody\n", "name: docs")
            .unwrap();
    skill_folder(tmp.path(), "syncedorg-userdocs", &stashed, false);

    remove_legacy(tmp.path(), &[(NESTED, "docs")], false);

    assert!(!tmp.path().join("skills/syncedorg-userdocs").exists());
}

#[test]
fn legacy_folder_stays_while_the_current_copy_is_missing() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "syncedorg-userdocs", "Body\n", false);

    remove_legacy(tmp.path(), &[(NESTED, "docs")], false);

    assert!(tmp
        .path()
        .join("skills/syncedorg-userdocs/SKILL.md")
        .is_file());
}

/// `a/b` flattens to `ab`, which is also the folder of a skill named `ab`.
#[test]
fn legacy_name_that_is_another_skills_current_folder_stays() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "b", "---\nname: b\n---\nBody\n", true);
    skill_folder(tmp.path(), "ab", "Body\n", false);

    remove_legacy(tmp.path(), &[("a/b", "b"), ("ab", "ab")], false);

    assert!(tmp.path().join("skills/ab/SKILL.md").is_file());
}

/// A skill with no `/` has the same legacy and current folder.
#[test]
fn skill_whose_legacy_name_is_its_current_folder_is_kept() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "docs", "Body\n", false);

    remove_legacy(tmp.path(), &[("docs", "docs")], false);

    assert!(tmp.path().join("skills/docs/SKILL.md").is_file());
}

/// Cursor requires `name` to equal the folder, so a skill the user wrote as
/// `ab` looks the same as a copy an old build flattened from `a/b`.
#[test]
fn users_own_skill_named_after_its_folder_survives_a_sync_whose_old_name_it_shares() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "b", "---\nname: b\n---\nBody\n", true);
    skill_folder(
        tmp.path(),
        "ab",
        "---\nname: ab\ndescription: Mine\n---\nMine\n",
        false,
    );

    remove_legacy(tmp.path(), &[("a/b", "b")], false);

    assert!(tmp.path().join("skills/ab/SKILL.md").is_file());
}

/// The marker means a current sync, of some other source, wrote the folder.
#[test]
fn legacy_named_folder_with_the_sync_marker_is_kept() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "docs", "---\nname: docs\n---\nBody\n", true);
    skill_folder(tmp.path(), "syncedorg-userdocs", "Body\n", true);

    remove_legacy(tmp.path(), &[(NESTED, "docs")], false);

    assert!(tmp
        .path()
        .join("skills/syncedorg-userdocs/SKILL.md")
        .is_file());
}

#[cfg(unix)]
#[test]
fn legacy_named_symlink_is_not_followed_or_removed() {
    let tmp = TempDir::new().unwrap();
    let elsewhere = TempDir::new().unwrap();
    std::fs::write(elsewhere.path().join("SKILL.md"), "Body\n").unwrap();
    skill_folder(tmp.path(), "docs", "---\nname: docs\n---\nBody\n", true);
    let link = tmp.path().join("skills/syncedorg-userdocs");
    std::os::unix::fs::symlink(elsewhere.path(), &link).unwrap();

    remove_legacy(tmp.path(), &[(NESTED, "docs")], false);

    assert!(link.symlink_metadata().is_ok());
    assert!(elsewhere.path().join("SKILL.md").is_file());
}

#[test]
fn legacy_named_folder_with_another_frontmatter_name_is_the_users() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "docs", "---\nname: docs\n---\nBody\n", true);
    skill_folder(
        tmp.path(),
        "syncedorg-userdocs",
        "---\nname: mine\n---\nBody\n",
        false,
    );

    remove_legacy(tmp.path(), &[(NESTED, "docs")], false);

    assert!(tmp
        .path()
        .join("skills/syncedorg-userdocs/SKILL.md")
        .is_file());
}

#[test]
fn dry_run_names_a_legacy_folder_without_removing_it() {
    let tmp = TempDir::new().unwrap();
    skill_folder(tmp.path(), "docs", "---\nname: docs\n---\nBody\n", true);
    skill_folder(tmp.path(), "syncedorg-userdocs", "Body\n", false);

    let report = remove_legacy(tmp.path(), &[(NESTED, "docs")], true);

    assert!(tmp
        .path()
        .join("skills/syncedorg-userdocs/SKILL.md")
        .is_file());
    assert!(report.warnings[0].starts_with("Would remove"), "{report:?}");
}
