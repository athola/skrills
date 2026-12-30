//! The registry commands (issue #206) as a user runs them, with an index on
//! disk and no network.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn skrills(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skrills"))
        .args(args)
        .env("HOME", home)
        .env("SKRILLS_OFFLINE", "1")
        .env("SKRILLS_REGISTRY", home.join("index"))
        .env_remove("XDG_CONFIG_HOME")
        .env_remove("COPILOT_HOME")
        .stdin(Stdio::null())
        .output()
        .expect("spawn skrills")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn home_with_index() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let index = serde_json::json!({
        "format": 1,
        "skills": {
            "alpha": {
                "description": "Reviews code",
                "repo": "o/r",
                "path": "skills/alpha",
                "releases": [{"version": "1.0.0", "commit": COMMIT, "sha256": "b".repeat(64)}],
            }
        }
    });
    fs::create_dir(home.path().join("index")).unwrap();
    fs::write(home.path().join("index/index.json"), index.to_string()).unwrap();
    home
}

#[test]
fn a_local_index_can_be_searched_offline() {
    let home = home_with_index();
    let output = skrills(
        home.path(),
        &["search-marketplace", "review", "--format", "json"],
    );
    assert!(output.status.success(), "{}", text(&output));
    let found: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(found[0]["name"], "alpha", "{found}");
    assert_eq!(found[0]["latest"], "1.0.0", "{found}");
}

#[test]
fn installing_offline_downloads_nothing_and_says_why() {
    let home = home_with_index();
    let output = skrills(home.path(), &["install", "alpha", "--yes"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("offline mode"), "{}", text(&output));
    assert!(!home.path().join(".claude/skills/alpha").exists());
}

/// Without a terminal nobody can answer, so nothing is installed on trust.
#[test]
fn installing_without_a_terminal_needs_yes() {
    let home = home_with_index();
    let output = skrills(home.path(), &["install", "alpha"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("--yes"), "{}", text(&output));
}

#[test]
fn outdated_with_no_installs_is_an_empty_list() {
    let home = home_with_index();
    let output = skrills(home.path(), &["outdated", "--format", "json"]);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "[]");
}
