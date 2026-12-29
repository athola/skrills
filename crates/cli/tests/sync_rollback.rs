//! `skrills sync-all` snapshots what it changes and `skrills sync-rollback`
//! undoes it. Every run gets its own `HOME`, so no test reads or writes the
//! real `~/.skrills`.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn skrills(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_skrills"))
        .env("HOME", home)
        .env_remove("SKRILLS_SNAPSHOT_RETENTION_DAYS")
        .args(args)
        .output()
        .expect("run skrills")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn seed_codex_skill(home: &Path) {
    let dir = home.join(".codex/skills/cli-test");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("SKILL.md"),
        "---\nname: cli-test\ndescription: CLI test skill\n---\n# CLI Test\n",
    )
    .unwrap();
}

fn snapshot_names(home: &Path) -> Vec<String> {
    let root = home.join(".skrills/snapshots");
    let Ok(reader) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut names: Vec<String> = reader
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn sync_all_to_every_target_takes_one_snapshot_for_the_invocation() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());

    let output = skrills(home.path(), &["sync-all", "--from", "codex"]);
    assert!(output.status.success(), "{}", stderr(&output));

    assert!(home
        .path()
        .join(".claude/skills/cli-test/SKILL.md")
        .exists());
    assert!(home
        .path()
        .join(".copilot/skills/cli-test/SKILL.md")
        .exists());
    assert_eq!(snapshot_names(home.path()).len(), 1);
}

#[test]
fn sync_all_dry_run_takes_no_snapshot() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());

    let output = skrills(home.path(), &["sync-all", "--from", "codex", "--dry-run"]);
    assert!(output.status.success(), "{}", stderr(&output));

    assert!(!home.path().join(".skrills/snapshots").exists());
}

#[test]
fn sync_rollback_deletes_what_the_last_sync_all_created() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(home.path(), &["sync-all", "--from", "codex"]);
    let synced = home.path().join(".claude/skills/cli-test/SKILL.md");
    assert!(synced.exists());

    let output = skrills(home.path(), &["sync-rollback"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Rolled back"),
        "{}",
        stdout(&output)
    );
    assert!(!synced.exists());
    assert!(home.path().join(".codex/skills/cli-test/SKILL.md").exists());
}

#[test]
fn sync_rollback_removes_the_skill_directory_the_sync_created() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(
        home.path(),
        &["sync-all", "--from", "codex", "--to", "claude"],
    );
    let skill_dir = home.path().join(".claude/skills/cli-test");
    assert!(skill_dir.is_dir());

    let output = skrills(home.path(), &["sync-rollback"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!skill_dir.exists());
}

#[test]
fn sync_rollback_names_a_created_directory_it_left_because_it_is_not_empty() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(
        home.path(),
        &["sync-all", "--from", "codex", "--to", "claude"],
    );
    let skill_dir = home.path().join(".claude/skills/cli-test");
    fs::write(skill_dir.join("notes.md"), "mine").unwrap();

    let output = skrills(home.path(), &["sync-rollback"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(skill_dir.join("notes.md").exists());
    let printed = stdout(&output);
    assert!(printed.contains("Left in place"), "{printed}");
    assert!(printed.contains("cli-test"), "{printed}");
}

#[test]
fn sync_rollback_keeps_a_file_edited_after_the_sync_unless_forced() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(
        home.path(),
        &["sync-all", "--from", "codex", "--to", "claude"],
    );
    let synced = home.path().join(".claude/skills/cli-test/SKILL.md");
    fs::write(&synced, "edited after the sync").unwrap();

    let output = skrills(home.path(), &["sync-rollback"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(printed.contains("Changed since the sync"), "{printed}");
    assert!(printed.contains("--force"), "{printed}");
    assert_eq!(
        fs::read_to_string(&synced).unwrap(),
        "edited after the sync"
    );

    let output = skrills(home.path(), &["sync-rollback", "--force"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!synced.exists());
}

#[test]
fn sync_rollback_of_an_older_snapshot_undoes_a_later_syncs_rewrite_without_force() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    let sync_to_claude = ["sync-all", "--from", "codex", "--to", "claude"];
    let output = skrills(home.path(), &sync_to_claude);
    assert!(output.status.success(), "{}", stderr(&output));
    fs::write(
        home.path().join(".codex/skills/cli-test/SKILL.md"),
        "---\nname: cli-test\ndescription: CLI test skill\n---\n# Changed at the source\n",
    )
    .unwrap();
    let output = skrills(home.path(), &sync_to_claude);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(snapshot_names(home.path()).len(), 2);
    let synced = home.path().join(".claude/skills/cli-test/SKILL.md");
    assert!(fs::read_to_string(&synced)
        .unwrap()
        .contains("Changed at the source"));
    let older = snapshot_names(home.path()).remove(0);

    let output = skrills(home.path(), &["sync-rollback", &older]);

    assert!(output.status.success(), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(!printed.contains("Changed since the sync"), "{printed}");
    assert!(!synced.exists());
}

#[test]
fn sync_rollback_force_and_list_conflict() {
    let home = tempfile::tempdir().unwrap();
    let output = skrills(home.path(), &["sync-rollback", "--list", "--force"]);
    assert!(!output.status.success());
    let shown = stderr(&output);
    assert!(shown.contains("cannot be used with"), "{shown}");
    assert!(shown.contains("--force"), "{shown}");
}

#[test]
fn sync_rollback_names_a_special_file_it_cannot_recreate() {
    let home = tempfile::tempdir().unwrap();
    let snapshot = home.path().join(".skrills/snapshots/20260101T000000Z");
    fs::create_dir_all(&snapshot).unwrap();
    let socket = home.path().join("agent.sock");
    fs::write(
        snapshot.join("manifest.jsonl"),
        format!(
            "{{\"path\":{},\"prior\":\"file\",\"kind\":\"special\"}}\n",
            serde_json::to_string(socket.to_str().unwrap()).unwrap()
        ),
    )
    .unwrap();

    let output = skrills(home.path(), &["sync-rollback"]);

    assert!(output.status.success(), "{}", stderr(&output));
    let printed = stdout(&output);
    assert!(printed.contains("Not restored"), "{printed}");
    assert!(printed.contains("agent.sock"), "{printed}");
}

#[test]
fn sync_rollback_restores_a_file_the_sync_overwrote() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    let existing = home.path().join(".claude/skills/cli-test/SKILL.md");
    fs::create_dir_all(existing.parent().unwrap()).unwrap();
    fs::write(
        &existing,
        "---\nname: cli-test\ndescription: mine\n---\n# Mine\n",
    )
    .unwrap();
    let output = skrills(
        home.path(),
        &["sync-all", "--from", "codex", "--to", "claude"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(fs::read_to_string(&existing)
        .unwrap()
        .contains("CLI test skill"));

    let output = skrills(home.path(), &["sync-rollback"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(fs::read_to_string(&existing).unwrap().contains("# Mine"));
}

#[test]
fn sync_rollback_list_shows_each_snapshot_with_its_timestamp() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(home.path(), &["sync-all", "--from", "codex"]);
    let names = snapshot_names(home.path());

    let output = skrills(home.path(), &["sync-rollback", "--list"]);

    assert!(output.status.success(), "{}", stderr(&output));
    let listing = stdout(&output);
    assert!(listing.contains(&names[0]), "{listing}");
    assert!(listing.contains(" UTC"), "{listing}");
    assert!(listing.contains("files"), "{listing}");
}

#[test]
fn sync_rollback_list_with_no_snapshots_says_so() {
    let home = tempfile::tempdir().unwrap();
    let output = skrills(home.path(), &["sync-rollback", "--list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("No snapshots"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn sync_rollback_with_no_snapshots_fails() {
    let home = tempfile::tempdir().unwrap();
    let output = skrills(home.path(), &["sync-rollback"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no snapshots"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn sync_rollback_can_restore_a_named_snapshot() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(home.path(), &["sync-all", "--from", "codex"]);
    let name = snapshot_names(home.path()).remove(0);

    let output = skrills(home.path(), &["sync-rollback", &name]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains(&name));
    assert!(!home
        .path()
        .join(".claude/skills/cli-test/SKILL.md")
        .exists());
}

#[test]
fn sync_rollback_rejects_an_unknown_snapshot_name() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(home.path(), &["sync-all", "--from", "codex"]);

    let output = skrills(home.path(), &["sync-rollback", "../../etc"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("no snapshot named"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn sync_rollback_list_and_a_snapshot_name_conflict() {
    let home = tempfile::tempdir().unwrap();
    let output = skrills(
        home.path(),
        &["sync-rollback", "--list", "20260101T000000Z"],
    );
    assert!(!output.status.success());
    let shown = stderr(&output);
    assert!(shown.contains("cannot be used with"), "{shown}");
    assert!(shown.contains("--list"), "{shown}");
}

#[test]
fn sync_rollback_that_fails_partway_prints_what_it_did_and_exits_non_zero() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    let existing = home.path().join(".claude/skills/cli-test/SKILL.md");
    fs::create_dir_all(existing.parent().unwrap()).unwrap();
    fs::write(
        &existing,
        "---\nname: cli-test\ndescription: mine\n---\n# Mine\n",
    )
    .unwrap();
    let output = skrills(
        home.path(),
        &["sync-all", "--from", "codex", "--to", "claude"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    fs::remove_file(&existing).unwrap();
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("users-own.txt"), "keep").unwrap();

    let output = skrills(home.path(), &["sync-rollback", "--force"]);

    assert!(!output.status.success());
    let printed = stdout(&output);
    assert!(printed.contains("Rolled back"), "{printed}");
    assert!(printed.contains("Not restored, failed"), "{printed}");
    assert!(printed.contains("SKILL.md"), "{printed}");
    let shown = stderr(&output);
    assert!(shown.contains("1 path(s) could not be restored"), "{shown}");
    assert!(existing.join("users-own.txt").exists());
}

#[test]
fn sync_all_prunes_snapshots_older_than_the_retention_period() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    let old = home.path().join(".skrills/snapshots/20200101T000000Z");
    fs::create_dir_all(&old).unwrap();

    let output = skrills(home.path(), &["sync-all", "--from", "codex"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!old.exists());
    assert_eq!(snapshot_names(home.path()).len(), 1);
}

#[test]
fn retention_days_env_keeps_snapshots_newer_than_the_setting() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    let old = home.path().join(".skrills/snapshots/20200101T000000Z");
    fs::create_dir_all(&old).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_skrills"))
        .env("HOME", home.path())
        .env("SKRILLS_SNAPSHOT_RETENTION_DAYS", "36500")
        .args(["sync-all", "--from", "codex"])
        .output()
        .unwrap();

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(old.exists());
}

#[test]
fn sync_agents_is_snapshotted_so_rollback_restores_agents_md() {
    let home = tempfile::tempdir().unwrap();
    let agents_md = home.path().join("AGENTS.md");
    fs::write(&agents_md, "# Mine\n").unwrap();

    let output = skrills(
        home.path(),
        &["sync-agents", "--path", agents_md.to_str().unwrap()],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    assert_ne!(fs::read_to_string(&agents_md).unwrap(), "# Mine\n");
    assert_eq!(snapshot_names(home.path()).len(), 1);

    let output = skrills(home.path(), &["sync-rollback"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(fs::read_to_string(&agents_md).unwrap(), "# Mine\n");
}

#[test]
fn sync_agents_with_a_parent_relative_path_is_snapshotted() {
    let home = tempfile::tempdir().unwrap();
    let work = home.path().join("work");
    fs::create_dir(&work).unwrap();
    let agents_md = home.path().join("AGENTS.md");
    fs::write(&agents_md, "# Mine\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_skrills"))
        .env("HOME", home.path())
        .current_dir(&work)
        .args(["sync-agents", "--path", "../AGENTS.md"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));

    let output = skrills(home.path(), &["sync-rollback"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(fs::read_to_string(&agents_md).unwrap(), "# Mine\n");
}

#[test]
fn mirror_refreshes_codex_agents_md_inside_its_own_snapshot() {
    let home = tempfile::tempdir().unwrap();

    let output = skrills(home.path(), &["mirror"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let agents_md = home.path().join(".codex/AGENTS.md");
    assert!(agents_md.exists());
    assert_eq!(snapshot_names(home.path()).len(), 1);

    let output = skrills(home.path(), &["sync-rollback"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(!agents_md.exists());
}

/// `sync-pull` only prints guidance until remote registries exist, so it has
/// nothing to snapshot; this pins that it writes nothing at all.
#[test]
fn sync_pull_takes_no_snapshot_and_writes_nothing_under_home() {
    let home = tempfile::tempdir().unwrap();

    let output = skrills(home.path(), &["sync-pull"]);

    assert!(output.status.success(), "{}", stderr(&output));
    let written: Vec<_> = fs::read_dir(home.path()).unwrap().collect();
    assert!(written.is_empty(), "sync-pull wrote {written:?}");
}

/// A sync killed before its first write leaves an empty snapshot, which plain
/// `sync-rollback` used to pick every time and report as rolled back.
#[test]
fn sync_rollback_says_which_empty_snapshot_it_skipped() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(home.path(), &["sync-all", "--from", "codex"]);
    let synced = home.path().join(".claude/skills/cli-test/SKILL.md");
    assert!(synced.exists());
    let empty = home.path().join(".skrills/snapshots/29991231T000000Z");
    fs::create_dir(&empty).unwrap();
    fs::write(empty.join("manifest.jsonl"), "").unwrap();

    let output = skrills(home.path(), &["sync-rollback"]);

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Skipped 29991231T000000Z: it is empty"),
        "{}",
        stdout(&output)
    );
    assert!(!synced.exists());
}

#[test]
fn sync_rollback_with_only_an_empty_snapshot_says_there_is_nothing_to_undo() {
    let home = tempfile::tempdir().unwrap();
    let empty = home.path().join(".skrills/snapshots/20261113T142530Z");
    fs::create_dir_all(&empty).unwrap();
    fs::write(empty.join("manifest.jsonl"), "").unwrap();

    let output = skrills(home.path(), &["sync-rollback"]);

    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("nothing to undo"),
        "{}",
        stderr(&output)
    );
}

/// The lock a running sync holds on its manifest, held here by the test.
#[test]
fn sync_rollback_says_which_running_sync_it_skipped() {
    let home = tempfile::tempdir().unwrap();
    seed_codex_skill(home.path());
    skrills(home.path(), &["sync-all", "--from", "codex"]);
    let running = home.path().join(".skrills/snapshots/29991231T000000Z");
    fs::create_dir(&running).unwrap();
    let manifest = fs::File::create(running.join("manifest.jsonl")).unwrap();
    manifest.lock().unwrap();

    let output = skrills(home.path(), &["sync-rollback"]);
    manifest.unlock().unwrap();

    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Skipped 29991231T000000Z: its sync is still running"),
        "{}",
        stdout(&output)
    );
}
