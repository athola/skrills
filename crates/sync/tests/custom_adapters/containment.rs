//! Configured paths must stay inside the adapter root, links included.

use super::*;

#[test]
fn a_relative_path_that_climbs_out_of_the_root_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let cases = [
        ("skills_dir = \"../outside\"", "skills_dir"),
        ("commands_dir = \"a/../../outside\"", "commands_dir"),
        ("agents_dir = \"..\"", "agents_dir"),
        ("instructions_file = \"../AGENTS.md\"", "instructions_file"),
        (
            "[mcp]\npath = \"../m.json\"\nservers_key = \"k\"",
            "mcp.path",
        ),
    ];
    for (line, key) in cases {
        let found = problems(
            &format!("name = \"x\"\nroot = \"/tmp/x\"\n{line}\n"),
            home.path(),
        );
        assert!(
            found
                .iter()
                .any(|p| matches!(p, ConfigProblem::PathEscapesRoot { key: k, .. } if *k == key)),
            "{line}: {found:?}"
        );
    }
}

#[test]
fn an_absolute_path_where_a_relative_one_is_expected_is_rejected() {
    let home = tempfile::tempdir().unwrap();

    let found = problems(
        "name = \"x\"\nroot = \"/tmp/x\"\nskills_dir = \"/etc\"\n",
        home.path(),
    );

    assert!(
        matches!(
            found.as_slice(),
            [ConfigProblem::PathEscapesRoot {
                key: "skills_dir",
                ..
            }]
        ),
        "{found:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_category_dir_that_is_a_symlink_out_of_the_root_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let outside = home.path().join("elsewhere");
    let root = home.path().join("tool");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(&outside, root.join("skills")).unwrap();

    let found = problems(
        &format!(
            "name = \"x\"\nroot = \"{}\"\nskills_dir = \"skills\"\n",
            root.display()
        ),
        home.path(),
    );

    assert!(
        matches!(
            found.as_slice(),
            [ConfigProblem::PathEscapesRoot {
                key: "skills_dir",
                ..
            }]
        ),
        "{found:?}"
    );
}

/// `canonicalize` fails on a dangling link, and the check fell back to the
/// link's parent, which is inside the root. The write then followed the link
/// and put the MCP file, with its env and header secrets, outside the root.
#[cfg(unix)]
#[test]
fn an_mcp_path_that_is_a_dangling_link_out_of_root_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let outside = home.path().join("elsewhere");
    let root = home.path().join("tool");
    fs::create_dir_all(&outside).unwrap();
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(outside.join("leak.json"), root.join("mcp.json")).unwrap();

    let found = problems(
        &format!(
            "name = \"x\"\nroot = \"{}\"\n[mcp]\npath = \"mcp.json\"\nservers_key = \"mcpServers\"\n",
            root.display()
        ),
        home.path(),
    );

    assert!(
        found.iter().any(|p| matches!(
            p,
            ConfigProblem::PathEscapesRoot {
                key: "mcp.path",
                ..
            }
        )),
        "{found:?}"
    );
    assert!(!outside.join("leak.json").exists());
}

/// The parent link points at a directory that does not exist yet, so only
/// the root itself canonicalized and the check passed.
#[cfg(unix)]
#[test]
fn a_category_dir_below_a_symlinked_parent_that_leaves_the_root_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let outside = home.path().join("elsewhere");
    let root = home.path().join("tool");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink(outside.join("later"), root.join("data")).unwrap();

    let found = problems(
        &format!(
            "name = \"x\"\nroot = \"{}\"\nskills_dir = \"data/skills\"\n",
            root.display()
        ),
        home.path(),
    );

    assert!(
        matches!(
            found.as_slice(),
            [ConfigProblem::PathEscapesRoot {
                key: "skills_dir",
                ..
            }]
        ),
        "{found:?}"
    );
    assert!(!outside.exists());
}

/// A dangling link whose target climbs back out through `..` below a
/// missing directory looks inside the root to a walk of what exists.
#[cfg(unix)]
#[test]
fn a_dangling_link_whose_target_climbs_out_through_a_missing_dir_is_rejected() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("tool");
    fs::create_dir_all(&root).unwrap();
    std::os::unix::fs::symlink("missing/../../elsewhere/rules.md", root.join("rules.md")).unwrap();

    let found = problems(
        &format!(
            "name = \"x\"\nroot = \"{}\"\ninstructions_file = \"rules.md\"\n",
            root.display()
        ),
        home.path(),
    );

    assert!(
        found.iter().any(|p| matches!(
            p,
            ConfigProblem::PathEscapesRoot {
                key: "instructions_file",
                ..
            }
        )),
        "{found:?}"
    );
}

/// A dangling link that stays inside the root (a dotfiles layout whose
/// target is written on the first sync) is fine.
#[cfg(unix)]
#[test]
fn a_dangling_link_that_stays_inside_the_root_is_accepted() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("tool");
    fs::create_dir_all(root.join("dotfiles")).unwrap();
    std::os::unix::fs::symlink("dotfiles/mcp.json", root.join("mcp.json")).unwrap();

    let config = parse(
        &format!(
            "name = \"x\"\nroot = \"{}\"\n[mcp]\npath = \"mcp.json\"\nservers_key = \"mcpServers\"\n",
            root.display()
        ),
        home.path(),
    );

    assert!(config.is_ok(), "{config:?}");
}

/// Only a root that does not exist yet has nothing to follow. Any other
/// failure to resolve it (a link loop, no permission) used to pass.
#[cfg(unix)]
#[test]
fn a_root_that_cannot_be_resolved_rejects_its_paths() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("tool");
    std::os::unix::fs::symlink(&root, &root).unwrap();

    let found = problems(
        &format!(
            "name = \"x\"\nroot = \"{}\"\nskills_dir = \"skills\"\n",
            root.display()
        ),
        home.path(),
    );

    assert!(
        found.iter().any(|p| matches!(
            p,
            ConfigProblem::PathEscapesRoot {
                key: "skills_dir",
                ..
            }
        )),
        "{found:?}"
    );
}

#[test]
fn a_root_that_does_not_exist_yet_accepts_its_paths() {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join("not-yet");

    let config = parse(
        &format!(
            "name = \"x\"\nroot = \"{}\"\nskills_dir = \"skills\"\n",
            root.display()
        ),
        home.path(),
    );

    assert!(config.is_ok(), "{config:?}");
}

/// Two kinds in one place read each other's files back as their own: every
/// agent would also sync as a command, and an MCP file holding instructions
/// is neither valid JSON nor the user's rules.
#[test]
fn two_keys_naming_one_path_are_both_rejected() {
    let home = tempfile::tempdir().unwrap();
    let cases = [
        (
            "commands_dir = \"md\"\nagents_dir = \"md\"\n",
            ("agents_dir", "commands_dir"),
        ),
        (
            "instructions_file = \"x.json\"\n[mcp]\npath = \"x.json\"\nservers_key = \"k\"\n",
            ("mcp.path", "instructions_file"),
        ),
        (
            "skills_dir = \"a\"\ncommands_dir = \"./a\"\n",
            ("commands_dir", "skills_dir"),
        ),
    ];
    for (lines, (key, other)) in cases {
        let found = problems(
            &format!("name = \"x\"\nroot = \"/tmp/x\"\n{lines}"),
            home.path(),
        );
        assert_eq!(
            found,
            vec![ConfigProblem::SharedPath { key, other }],
            "{lines}"
        );
    }
}
