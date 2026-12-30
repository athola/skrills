//! The skill marketplace commands (issue #206) as a user runs them, with an
//! index on disk and no network.

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn skrills(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skrills"))
        .args(args)
        .env("HOME", home)
        .env("SKRILLS_OFFLINE", "1")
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

fn json(output: &Output) -> serde_json::Value {
    assert!(output.status.success(), "{}", text(output));
    serde_json::from_slice(&output.stdout).unwrap()
}

/// A home whose user added one local marketplace, `team`.
fn home_with_marketplace() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let index = format!(
        r#"
name = "team"
[defaults]
repo = "o/r"
[categories.review]
description = "Reading code"
[skills.alpha]
description = "Finds bugs"
category = "review"
path = "skills/alpha"
[[skills.alpha.releases]]
version = "1.0.0"
commit = "{}"
sha256 = "{}"
[skills.beta]
description = "Not pinned yet"
path = "skills/beta"
"#,
        "a".repeat(40),
        "b".repeat(64)
    );
    fs::create_dir(home.path().join("index")).unwrap();
    fs::write(home.path().join("index/skills.toml"), index).unwrap();
    let source = home.path().join("index");
    let added = skrills(
        home.path(),
        &["marketplace", "add", source.to_str().unwrap()],
    );
    assert!(added.status.success(), "{}", text(&added));
    home
}

#[test]
fn a_marketplace_is_added_listed_searched_and_removed() {
    let home = home_with_marketplace();
    let run = |args: &[&str]| skrills(home.path(), args);

    let listed = json(&run(&["marketplace", "list", "--format", "json"]));
    assert_eq!(listed[0]["name"], "team", "{listed}");
    assert_eq!(listed[0]["skills"], 2, "{listed}");
    assert_eq!(listed[0]["categories"]["review"], "Reading code");

    let found = json(&run(&["search-marketplace", "review", "--format", "json"]));
    assert_eq!(found["total"], 1, "{found}");
    assert_eq!(found["skills"][0]["name"], "alpha", "{found}");
    assert_eq!(found["skills"][0]["marketplace"], "team", "{found}");
    assert_eq!(found["skills"][0]["latest"], "1.0.0", "{found}");

    assert!(run(&["marketplace", "remove", "team"]).status.success());
    let none = run(&["search-marketplace"]);
    assert!(!none.status.success());
    assert!(text(&none).contains("marketplace add"), "{}", text(&none));
}

#[test]
fn installing_offline_downloads_nothing_and_says_why() {
    let home = home_with_marketplace();
    let output = skrills(home.path(), &["install", "alpha@team", "--yes"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("offline mode"), "{}", text(&output));
    assert!(!home.path().join(".claude/skills/alpha").exists());
}

#[test]
fn a_skill_nobody_pinned_is_not_installed() {
    let home = home_with_marketplace();
    let output = skrills(home.path(), &["install", "beta", "--yes"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("no release"), "{}", text(&output));
}

/// Without a terminal nobody can answer, so nothing is installed on trust.
#[test]
fn installing_without_a_terminal_needs_yes() {
    let home = home_with_marketplace();
    let output = skrills(home.path(), &["install", "alpha"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("--yes"), "{}", text(&output));
}

#[test]
fn a_target_without_an_adapter_is_named() {
    let home = home_with_marketplace();
    let output = skrills(
        home.path(),
        &["install", "alpha", "--yes", "--target", "claude,windsurf"],
    );
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("windsurf"), "{}", text(&output));
}

#[test]
fn outdated_with_no_installs_is_an_empty_list() {
    let home = home_with_marketplace();
    let output = skrills(home.path(), &["outdated", "--format", "json"]);
    assert_eq!(json(&output), serde_json::json!([]));
}
