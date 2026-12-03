//! `skill-rollback` lists a skill's git history and restores an older
//! version of its SKILL.md. Runs the binary against a real git repository
//! with two commits of one skill.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const V1: &str = "---\nname: alpha\ndescription: First\n---\n# One\n";
const V2: &str = "---\nname: alpha\ndescription: Second\n---\n# Two\n";

/// git with no user or system config, so a signing or hook setting on the
/// machine cannot change what the test sees.
fn git(dir: &Path, args: &[&str]) -> Output {
    let output = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn git");
    assert!(output.status.success(), "git {args:?}: {output:?}");
    output
}

/// A repository whose `skills/alpha/SKILL.md` was committed as V1, then V2.
fn repo_with_two_versions() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("skills/alpha/SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    git(tmp.path(), &["init", "-q"]);
    for (body, message) in [(V1, "v1"), (V2, "v2")] {
        std::fs::write(&file, body).unwrap();
        git(tmp.path(), &["add", "."]);
        git(tmp.path(), &["commit", "-q", "-m", message]);
    }
    (tmp, file)
}

fn rollback(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skrills"))
        .args(["skill-rollback", "alpha", "--format", "json", "--skill-dir"])
        .arg(root.join("skills"))
        .args(args)
        .env("HOME", root)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("spawn skrills")
}

fn json(output: &Output) -> serde_json::Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

fn messages(value: &serde_json::Value) -> Vec<&str> {
    value["available_versions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["message"].as_str().unwrap())
        .collect()
}

#[test]
fn without_a_version_it_lists_the_history_newest_first() {
    let (tmp, file) = repo_with_two_versions();

    let value = json(&rollback(tmp.path(), &[]));

    assert_eq!(messages(&value), ["v2", "v1"], "{value}");
    assert_eq!(value["rolled_back"], false);
    assert_eq!(std::fs::read_to_string(file).unwrap(), V2);
}

/// The old content lands in the working tree only; the index still holds V2,
/// so nothing is staged behind the user's back.
#[test]
fn a_version_restores_that_content_without_staging_it() {
    let (tmp, file) = repo_with_two_versions();
    let listing = json(&rollback(tmp.path(), &[]));
    let v1 = listing["available_versions"][1]["hash"].as_str().unwrap();
    let v2 = listing["available_versions"][0]["hash"].as_str().unwrap();

    let value = json(&rollback(tmp.path(), &["--version", v1]));

    assert_eq!(value["rolled_back"], true, "{value}");
    assert_eq!(value["from_version"], v2);
    assert_eq!(value["to_version"], v1);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), V1);
    let staged = git(tmp.path(), &["diff", "--cached", "--name-only"]);
    assert!(staged.stdout.is_empty(), "{staged:?}");
}

#[test]
fn uncommitted_edits_refuse_the_rollback_and_stay() {
    let (tmp, file) = repo_with_two_versions();
    let v1 = json(&rollback(tmp.path(), &[]))["available_versions"][1]["hash"]
        .as_str()
        .unwrap()
        .to_string();
    std::fs::write(&file, "edited\n").unwrap();

    let output = rollback(tmp.path(), &["--version", &v1]);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("uncommitted changes"),
        "{output:?}"
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), "edited\n");
}

/// Only a hex hash reaches git, so a revision expression or an option-like
/// string is refused before anything runs.
#[test]
fn a_version_that_is_not_a_hex_hash_is_refused() {
    let (tmp, file) = repo_with_two_versions();

    let output = rollback(tmp.path(), &["--version", "HEAD~1"]);

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("Invalid version hash"),
        "{output:?}"
    );
    assert_eq!(std::fs::read_to_string(file).unwrap(), V2);
}

#[test]
fn a_skill_outside_git_has_no_versions_to_offer() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("skills/alpha/SKILL.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, V1).unwrap();

    let value = json(&rollback(tmp.path(), &[]));

    assert_eq!(value["rolled_back"], false, "{value}");
    assert!(messages(&value).is_empty(), "{value}");
}
