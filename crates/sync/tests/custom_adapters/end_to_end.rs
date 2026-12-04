//! Syncs into, out of and back from a custom adapter.

use super::*;

fn seed_claude(home: &Path) {
    put(&home.join(".claude/commands/hello.md"), "# Hello\n");
    put(
        &home.join(".claude/skills/alpha/SKILL.md"),
        "---\nname: alpha\ndescription: A\n---\n\nBody\n",
    );
    put(&home.join(".claude/skills/alpha/notes.md"), "notes\n");
    put(
        &home.join(".claude/agents/rev.md"),
        "---\nname: rev\ndescription: R\n---\nBody\n",
    );
}

const SKILLS_AND_COMMANDS_ONLY: &str = r#"
name = "windsurf"
root = "~/.windsurf"
skills_dir = "skills"
commands_dir = "workflows"
"#;

fn windsurf() -> SyncEndpoint {
    SyncEndpoint::Custom("windsurf".to_string())
}

fn sync_params() -> SyncParams {
    SyncParams {
        from: Some("claude".to_string()),
        ..Default::default()
    }
}

#[test]
fn sync_from_claude_writes_skills_and_commands_and_skips_unsupported_categories() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    seed_claude(home.path());
    write_adapter_file(home.path(), "windsurf.toml", SKILLS_AND_COMMANDS_ONLY);

    let report = sync_between_endpoints(&claude(), &windsurf(), &sync_params()).unwrap();

    let root = home.path().join(".windsurf");
    assert_eq!(report.skills.written, 1);
    assert_eq!(report.commands.written, 1);
    assert!(root.join("skills/alpha/SKILL.md").is_file());
    assert!(root.join("skills/alpha/notes.md").is_file());
    assert_eq!(
        fs::read_to_string(root.join("workflows/hello.md")).unwrap(),
        "# Hello\n"
    );
    assert!(!root.join("agents").exists(), "agents are not configured");
    assert!(
        report
            .agents
            .skipped
            .iter()
            .any(|reason| matches!(reason, SkipReason::UnsupportedField { .. })),
        "{:?}",
        report.agents.skipped
    );
}

#[test]
fn a_dry_run_into_a_custom_adapter_writes_nothing() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    seed_claude(home.path());
    write_adapter_file(home.path(), "windsurf.toml", SKILLS_AND_COMMANDS_ONLY);
    let params = SyncParams {
        dry_run: true,
        ..sync_params()
    };

    let report = sync_between_endpoints(&claude(), &windsurf(), &params).unwrap();

    assert_eq!(report.skills.written, 1);
    assert!(!home.path().join(".windsurf").exists());
}

#[test]
fn a_second_sync_into_a_custom_adapter_writes_nothing_new() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    seed_claude(home.path());
    write_adapter_file(home.path(), "windsurf.toml", SKILLS_AND_COMMANDS_ONLY);
    let _report = sync_between_endpoints(&claude(), &windsurf(), &sync_params()).unwrap();

    let again = sync_between_endpoints(&claude(), &windsurf(), &sync_params()).unwrap();

    assert_eq!(again.skills.written, 0);
    assert_eq!(again.commands.written, 0);
}

#[test]
fn rolling_back_a_sync_into_a_custom_adapter_removes_what_it_created() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    seed_claude(home.path());
    write_adapter_file(home.path(), "windsurf.toml", SKILLS_AND_COMMANDS_ONLY);
    // A file the target already had must come back as it was.
    let existing = home.path().join(".windsurf/workflows/hello.md");
    put(&existing, "# Mine\n");
    let _report = sync_between_endpoints(&claude(), &windsurf(), &sync_params()).unwrap();
    assert_eq!(fs::read_to_string(&existing).unwrap(), "# Hello\n");

    let snapshots = skrills_sync::snapshot::default_root().unwrap();
    let rolled = skrills_sync::snapshot::rollback(&snapshots, None).unwrap();

    assert!(rolled.restored >= 1 && rolled.removed >= 1, "{rolled:?}");
    assert_eq!(fs::read_to_string(&existing).unwrap(), "# Mine\n");
    assert!(!home.path().join(".windsurf/skills/alpha/SKILL.md").exists());
    assert!(!home.path().join(".windsurf/skills/alpha/notes.md").exists());
}

#[test]
fn a_custom_adapter_can_be_the_source_of_a_sync() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    write_adapter_file(home.path(), "windsurf.toml", SKILLS_AND_COMMANDS_ONLY);
    put(&home.path().join(".windsurf/workflows/ship.md"), "# Ship\n");
    let params = SyncParams {
        from: Some("windsurf".to_string()),
        ..Default::default()
    };

    let report = sync_between_endpoints(&windsurf(), &claude(), &params).unwrap();

    assert_eq!(report.commands.written, 1);
    assert_eq!(
        fs::read_to_string(home.path().join(".claude/commands/ship.md")).unwrap(),
        "# Ship\n"
    );
}

/// Interactive decisions use the default whole-category scope: a rejection
/// skips the category and leaves the target's bytes alone.
#[test]
fn rejecting_every_change_interactively_leaves_a_custom_target_untouched() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    seed_claude(home.path());
    write_adapter_file(home.path(), "windsurf.toml", SKILLS_AND_COMMANDS_ONLY);
    let existing = home.path().join(".windsurf/workflows/hello.md");
    put(&existing, "# Mine\n");
    let params = SyncParams {
        interactive: true,
        ..sync_params()
    };
    let decider: Arc<dyn skrills_sync::ItemDecider> =
        Arc::new(|_: &ItemChange| Ok(Decision::Reject));

    let report =
        sync_between_endpoints_with_decider(&claude(), &windsurf(), &params, decider).unwrap();

    assert_eq!(fs::read_to_string(&existing).unwrap(), "# Mine\n");
    assert!(!home.path().join(".windsurf/skills").exists());
    for (category, phase) in [("skills", &report.skills), ("commands", &report.commands)] {
        assert_eq!(phase.written, 0, "{category}");
        assert!(
            phase
                .skipped
                .iter()
                .any(|reason| matches!(reason, SkipReason::Declined { .. })),
            "{category}: {:?}",
            phase.skipped
        );
    }
}

#[test]
fn accepting_every_change_interactively_writes_to_a_custom_target() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    seed_claude(home.path());
    write_adapter_file(home.path(), "windsurf.toml", SKILLS_AND_COMMANDS_ONLY);
    let params = SyncParams {
        interactive: true,
        ..sync_params()
    };
    let decider: Arc<dyn skrills_sync::ItemDecider> =
        Arc::new(|_: &ItemChange| Ok(Decision::Accept));

    let report =
        sync_between_endpoints_with_decider(&claude(), &windsurf(), &params, decider).unwrap();

    assert!(home
        .path()
        .join(".windsurf/skills/alpha/SKILL.md")
        .is_file());
    assert_eq!(
        fs::read_to_string(home.path().join(".windsurf/workflows/hello.md")).unwrap(),
        "# Hello\n"
    );
    assert_eq!((report.skills.written, report.commands.written), (1, 1));
}
