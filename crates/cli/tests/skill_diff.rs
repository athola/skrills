//! `skill-diff` compares every copy of one skill across the CLIs' skill
//! directories. Runs the binary against a temp HOME holding copies under
//! `~/.agents/skills` (where sync writes for Codex) and `~/.cursor/skills`.

use std::path::Path;
use std::process::{Command, Output};

fn skill(description: &str) -> String {
    format!("---\nname: alpha\ndescription: {description}\n---\n# Alpha\n\nBody.\n")
}

fn home_with(copies: &[(&str, &str)]) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    for (dir, body) in copies {
        let file = home.path().join(dir).join("alpha/SKILL.md");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }
    home
}

fn skill_diff(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skrills"))
        .arg("skill-diff")
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("SKRILLS_SKILL_DIR")
        .env_remove("SKRILLS_INCLUDE_CLAUDE")
        .output()
        .expect("spawn skrills")
}

fn json(output: &Output) -> serde_json::Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

#[test]
fn an_unknown_skill_fails_and_names_it() {
    let home = home_with(&[]);

    let output = skill_diff(home.path(), &["missing"]);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("'missing' not found"),
        "{output:?}"
    );
}

#[test]
fn a_single_copy_is_reported_as_having_nothing_to_compare() {
    let home = home_with(&[(".agents/skills", &skill("One"))]);

    let output = skill_diff(home.path(), &["alpha"]);

    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("only found in"), "{stdout}");
    assert!(stdout.contains("No diff available"), "{stdout}");
}

#[test]
fn identical_copies_are_reported_identical() {
    let body = skill("Same");
    let home = home_with(&[(".agents/skills", &body), (".cursor/skills", &body)]);

    let value = json(&skill_diff(home.path(), &["alpha", "--format", "json"]));

    assert_eq!(value["identical"], true, "{value}");
    assert_eq!(value["comparisons"].as_array().map(Vec::len), Some(1));
    assert!(value["comparisons"][0]["diff"].is_null(), "{value}");
}

/// Which copy is `a` follows root order, so the checks accept either side.
#[test]
fn differing_copies_carry_a_unified_diff_in_json_and_text() {
    let home = home_with(&[
        (".agents/skills", &skill("Short")),
        (
            ".cursor/skills",
            &skill("A much longer description of the same skill"),
        ),
    ]);

    let value = json(&skill_diff(home.path(), &["alpha", "--format", "json"]));
    assert_eq!(value["identical"], false, "{value}");
    let comparison = &value["comparisons"][0];
    let diff = comparison["diff"].as_str().unwrap_or_default();
    for changed in ["description: Short", "description: A much longer"] {
        assert!(
            diff.contains(&format!("-{changed}")) || diff.contains(&format!("+{changed}")),
            "{diff}"
        );
    }
    assert_ne!(comparison["token_diff"], 0, "{value}");

    let text = skill_diff(home.path(), &["alpha"]);
    assert!(text.status.success(), "{text:?}");
    let stdout = String::from_utf8_lossy(&text.stdout);
    assert!(stdout.contains(" vs "), "{stdout}");
    assert!(
        stdout.contains("found in 2 copies with differences"),
        "{stdout}"
    );
}

/// The same gate as the MCP tool and the other commands that read skills.
#[test]
fn claude_skills_are_compared_only_when_included() {
    let home = home_with(&[
        (".agents/skills", &skill("One")),
        (".claude/skills", &skill("Two")),
    ]);

    let output = skill_diff(home.path(), &["alpha", "--format", "json"]);
    assert_eq!(json(&output)["found_in"], serde_json::json!(["agent"]));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("SKRILLS_INCLUDE_CLAUDE=1"), "{stderr}");

    let output = Command::new(env!("CARGO_BIN_EXE_skrills"))
        .args(["skill-diff", "alpha", "--format", "json"])
        .current_dir(home.path())
        .env("HOME", home.path())
        .env("SKRILLS_INCLUDE_CLAUDE", "1")
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("SKRILLS_SKILL_DIR")
        .output()
        .unwrap();
    let value = json(&output);
    assert_eq!(
        value["found_in"].as_array().map(Vec::len),
        Some(2),
        "{value}"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("SKRILLS_INCLUDE_CLAUDE"), "{stderr}");
}

/// A copy that is not UTF-8 is found but cannot be compared. Leaving it out
/// silently made the other copy look like the only one.
#[test]
fn a_copy_that_cannot_be_read_is_named() {
    let home = home_with(&[(".agents/skills", &skill("One")), (".cursor/skills", "")]);
    let broken = home.path().join(".cursor/skills/alpha/SKILL.md");
    std::fs::write(&broken, [0xff, 0xfe]).unwrap();

    let output = skill_diff(home.path(), &["alpha", "--format", "json"]);

    let value = json(&output);
    assert_eq!(value["unreadable"][0]["path"], broken.to_str().unwrap());
    assert!(value["unreadable"][0]["error"].is_string(), "{value}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Could not read"), "{stderr}");
}

#[test]
fn a_skill_whose_only_copy_cannot_be_read_fails() {
    let home = home_with(&[(".cursor/skills", "")]);
    std::fs::write(
        home.path().join(".cursor/skills/alpha/SKILL.md"),
        [0xff, 0xfe],
    )
    .unwrap();

    let output = skill_diff(home.path(), &["alpha"]);

    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("could not be read"), "{stderr}");
    assert!(!stderr.contains("not found"), "{stderr}");
}
