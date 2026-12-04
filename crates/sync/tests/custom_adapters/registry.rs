//! Loading adapter files, and resolving endpoint names to adapters.

use super::*;

#[test]
fn a_missing_adapters_directory_is_an_empty_registry() {
    let home = tempfile::tempdir().unwrap();

    assert!(load_adapter_files(home.path()).unwrap().is_empty());
}

#[test]
fn only_toml_files_are_adapters_and_each_keeps_its_path() {
    let home = tempfile::tempdir().unwrap();
    write_adapter_file(home.path(), "windsurf.toml", WINDSURF);
    write_adapter_file(home.path(), "notes.txt", "not an adapter");

    let files = load_adapter_files(home.path()).unwrap();

    assert_eq!(files.len(), 1);
    assert_eq!(
        files[0].path,
        adapters_dir(home.path()).join("windsurf.toml")
    );
    assert_eq!(files[0].outcome.as_ref().unwrap().name(), "windsurf");
}

#[test]
fn a_name_equal_to_a_built_in_is_rejected_whatever_its_case() {
    let home = tempfile::tempdir().unwrap();
    for builtin in ["claude", "codex", "copilot", "cursor"] {
        write_adapter_file(
            home.path(),
            &format!("{builtin}.toml"),
            &format!("name = \"{builtin}\"\nroot = \"/tmp/x\"\n"),
        );
    }

    let files = load_adapter_files(home.path()).unwrap();

    assert_eq!(files.len(), 4);
    for file in files {
        let found = file.outcome.expect_err("built-in name must be rejected");
        assert!(
            found
                .iter()
                .any(|p| matches!(p, ConfigProblem::BuiltinNameClash(_))),
            "{}: {found:?}",
            file.path.display()
        );
    }
}

#[test]
fn two_files_with_one_name_are_both_rejected_naming_the_other() {
    let home = tempfile::tempdir().unwrap();
    let body = "name = \"dup\"\nroot = \"/tmp/x\"\n";
    write_adapter_file(home.path(), "a.toml", body);
    write_adapter_file(home.path(), "b.toml", body);

    let files = load_adapter_files(home.path()).unwrap();

    let dir = adapters_dir(home.path());
    assert_eq!(
        files[0].outcome,
        Err(vec![ConfigProblem::DuplicateName {
            name: "dup".into(),
            other: dir.join("b.toml")
        }])
    );
    assert_eq!(
        files[1].outcome,
        Err(vec![ConfigProblem::DuplicateName {
            name: "dup".into(),
            other: dir.join("a.toml")
        }])
    );
}

// --- endpoints ---

#[test]
fn a_built_in_name_parses_as_the_platform_whatever_its_case() {
    assert_eq!(
        "CLAUDE".parse::<SyncEndpoint>(),
        Ok(SyncEndpoint::Builtin(Platform::Claude))
    );
    assert_eq!(
        "cursor".parse::<SyncEndpoint>(),
        Ok(SyncEndpoint::Builtin(Platform::Cursor))
    );
}

#[test]
fn any_other_name_parses_as_a_custom_endpoint_to_be_resolved_later() {
    assert_eq!(
        "windsurf".parse::<SyncEndpoint>(),
        Ok(SyncEndpoint::Custom("windsurf".to_string()))
    );
    assert_eq!(
        SyncEndpoint::Custom("windsurf".into()).to_string(),
        "windsurf"
    );
}

#[test]
fn a_platform_converts_to_its_endpoint() {
    assert_eq!(
        SyncEndpoint::from(Platform::Codex),
        SyncEndpoint::Builtin(Platform::Codex)
    );
}

#[test]
fn an_unknown_name_lists_the_built_ins_and_the_configured_adapters() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    write_adapter_file(home.path(), "windsurf.toml", WINDSURF);

    let err = create_endpoint_adapter(&SyncEndpoint::Custom("nope".into()))
        .err()
        .expect("unknown name")
        .to_string();

    for expected in ["nope", "claude", "codex", "copilot", "cursor", "windsurf"] {
        assert!(err.contains(expected), "{expected} missing from: {err}");
    }
}

#[test]
fn an_unknown_name_says_so_when_no_adapter_is_configured() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));

    let err = create_endpoint_adapter(&SyncEndpoint::Custom("nope".into()))
        .err()
        .expect("unknown name")
        .to_string();

    assert!(err.contains("none configured"), "{err}");
}

#[test]
fn a_configured_name_whose_file_is_invalid_names_the_file_and_the_problem() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));
    write_adapter_file(
        home.path(),
        "windsurf.toml",
        "name = \"windsurf\"\nroot = \"/tmp/x\"\nskills_dir = \"../out\"\n",
    );

    let err = create_endpoint_adapter(&SyncEndpoint::Custom("windsurf".into()))
        .err()
        .expect("invalid config")
        .to_string();

    assert!(err.contains("windsurf.toml"), "{err}");
    assert!(err.contains("skills_dir"), "{err}");
}

/// `Custom` can be built directly with any string. A built-in name or a
/// path used to fail later as an unknown adapter, which hid the reason.
#[test]
fn a_custom_endpoint_with_a_built_in_or_malformed_name_says_why_it_is_refused() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));

    let refusal = |name: &str| {
        create_endpoint_adapter(&SyncEndpoint::Custom(name.into()))
            .err()
            .expect("refused")
            .to_string()
    };

    let builtin = refusal("claude");
    assert!(builtin.contains("built-in platform"), "{builtin}");
    let path = refusal("../x");
    assert!(path.contains("must be lowercase letters"), "{path}");
}

#[test]
fn a_custom_source_defaults_to_claude_and_lists_every_built_in_as_another_target() {
    let custom = SyncEndpoint::Custom("windsurf".into());

    assert_eq!(custom.default_target(), claude());
    assert_eq!(
        custom.other_targets(),
        Platform::ALL
            .into_iter()
            .map(SyncEndpoint::Builtin)
            .collect::<Vec<_>>()
    );
    assert!(!SyncEndpoint::Builtin(Platform::Cursor)
        .other_targets()
        .contains(&SyncEndpoint::Builtin(Platform::Cursor)));
}

#[test]
fn a_built_in_endpoint_creates_the_built_in_adapter() {
    let _guard = skrills_test_utils::env_guard();
    let home = tempfile::tempdir().unwrap();
    let _home = skrills_test_utils::set_env_var("HOME", Some(home.path().to_str().unwrap()));

    let adapter = create_endpoint_adapter(&SyncEndpoint::Builtin(Platform::Cursor)).unwrap();

    assert_eq!(adapter.name(), "cursor");
}
