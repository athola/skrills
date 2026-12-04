//! The adapter file schema, its validation, and which categories a config turns on.

use super::*;

#[test]
fn a_full_config_resolves_every_path_under_the_expanded_root() {
    let home = tempfile::tempdir().unwrap();

    let config = parse(WINDSURF, home.path()).unwrap();

    let root = home.path().join(".windsurf");
    assert_eq!(config.name(), "windsurf");
    assert_eq!(config.root(), root);
    assert_eq!(config.skills_dir(), Some(root.join("skills").as_path()));
    assert_eq!(
        config.commands_dir(),
        Some(root.join("workflows").as_path())
    );
    assert_eq!(config.agents_dir(), Some(root.join("agents").as_path()));
    assert_eq!(
        config.instructions_file(),
        Some(root.join("rules.md").as_path())
    );
    let mcp = config.mcp().unwrap();
    assert_eq!(mcp.path, root.join("mcp_config.json"));
    assert_eq!(mcp.servers_key, "mcpServers");
}

#[test]
fn invalid_toml_is_a_parse_problem() {
    let home = tempfile::tempdir().unwrap();

    let found = problems("name = ", home.path());

    assert!(
        matches!(found.as_slice(), [ConfigProblem::Parse(_)]),
        "{found:?}"
    );
}

#[test]
fn an_unknown_key_is_a_parse_problem_so_typos_are_not_silently_ignored() {
    let home = tempfile::tempdir().unwrap();

    let found = problems(
        "name = \"x\"\nroot = \"/tmp/x\"\nskill_dir = \"skills\"\n",
        home.path(),
    );

    assert!(
        matches!(found.as_slice(), [ConfigProblem::Parse(_)]),
        "{found:?}"
    );
}

#[test]
fn missing_name_and_root_are_both_reported() {
    let home = tempfile::tempdir().unwrap();

    let found = problems("skills_dir = \"skills\"\n", home.path());

    assert!(
        found.contains(&ConfigProblem::MissingKey("name")),
        "{found:?}"
    );
    assert!(
        found.contains(&ConfigProblem::MissingKey("root")),
        "{found:?}"
    );
}

#[test]
fn an_mcp_table_needs_both_path_and_servers_key() {
    let home = tempfile::tempdir().unwrap();

    let no_key = problems(
        "name = \"x\"\nroot = \"/tmp/x\"\n[mcp]\npath = \"m.json\"\n",
        home.path(),
    );
    let no_path = problems(
        "name = \"x\"\nroot = \"/tmp/x\"\n[mcp]\nservers_key = \"mcpServers\"\n",
        home.path(),
    );

    assert_eq!(no_key, vec![ConfigProblem::MissingKey("mcp.servers_key")]);
    assert_eq!(no_path, vec![ConfigProblem::MissingKey("mcp.path")]);
}

#[test]
fn a_root_that_is_not_absolute_after_tilde_expansion_is_rejected() {
    let home = tempfile::tempdir().unwrap();

    let found = problems("name = \"x\"\nroot = \"relative/dir\"\n", home.path());

    assert!(
        matches!(found.as_slice(), [ConfigProblem::RootNotAbsolute(_)]),
        "{found:?}"
    );
}

#[test]
fn a_bare_tilde_root_is_the_home_directory() {
    let home = tempfile::tempdir().unwrap();

    let config = parse("name = \"x\"\nroot = \"~\"\n", home.path()).unwrap();

    assert_eq!(config.root(), home.path());
}

#[test]
fn names_must_be_lowercase_words() {
    let home = tempfile::tempdir().unwrap();

    for bad in ["", "Wind Surf", "../evil", "UPPER", "-lead"] {
        let found = problems(
            &format!("name = \"{bad}\"\nroot = \"/tmp/x\"\n"),
            home.path(),
        );
        assert!(
            found
                .iter()
                .any(|p| matches!(p, ConfigProblem::InvalidName(_))),
            "{bad:?}: {found:?}"
        );
    }
}

// --- categories ---

/// The configured flag first, then the four that must be off.
type SupportView = fn(&skrills_sync::FieldSupport) -> [bool; 5];

/// Each category's key alone turns on exactly that category, so the
/// orchestrator skips the rest with `UnsupportedField`.
#[test]
fn only_configured_categories_are_supported_in_both_directions() {
    let home = tempfile::tempdir().unwrap();
    let base = "name = \"x\"\nroot = \"/tmp/x\"\n";
    let cases: [(&str, SupportView); 5] = [
        ("skills_dir = \"s\"\n", |f| {
            [
                f.skills,
                f.commands,
                f.agents,
                f.instructions,
                f.mcp_servers,
            ]
        }),
        ("commands_dir = \"c\"\n", |f| {
            [
                f.commands,
                f.skills,
                f.agents,
                f.instructions,
                f.mcp_servers,
            ]
        }),
        ("agents_dir = \"a\"\n", |f| {
            [
                f.agents,
                f.skills,
                f.commands,
                f.instructions,
                f.mcp_servers,
            ]
        }),
        ("instructions_file = \"i.md\"\n", |f| {
            [
                f.instructions,
                f.skills,
                f.commands,
                f.agents,
                f.mcp_servers,
            ]
        }),
        ("[mcp]\npath = \"m.json\"\nservers_key = \"k\"\n", |f| {
            [
                f.mcp_servers,
                f.skills,
                f.commands,
                f.agents,
                f.instructions,
            ]
        }),
    ];
    for (extra, view) in cases {
        let adapter = ConfigAdapter::new(parse(&format!("{base}{extra}"), home.path()).unwrap());
        for support in [adapter.read_support(), adapter.write_support()] {
            let flags = view(&support);
            assert!(flags[0], "{extra}: the configured category is on");
            assert!(flags[1..].iter().all(|on| !on), "{extra}: the rest are off");
            assert!(
                !support.preferences && !support.hooks && !support.plugin_assets,
                "{extra}"
            );
        }
    }
}

#[test]
fn a_config_with_no_categories_supports_nothing() {
    let home = tempfile::tempdir().unwrap();
    let adapter =
        ConfigAdapter::new(parse("name = \"x\"\nroot = \"/tmp/x\"\n", home.path()).unwrap());

    let support = adapter.write_support();

    assert!(!support.skills && !support.commands && !support.agents);
    assert!(!support.instructions && !support.mcp_servers);
}

#[test]
fn categories_lists_the_configured_ones_by_name() {
    let home = tempfile::tempdir().unwrap();

    let all = parse(WINDSURF, home.path()).unwrap();
    let some = parse(
        "name = \"x\"\nroot = \"/tmp/x\"\nskills_dir = \"s\"\n",
        home.path(),
    )
    .unwrap();

    assert_eq!(
        all.categories(),
        vec![
            "skills",
            "commands",
            "agents",
            "instructions",
            "mcp_servers"
        ]
    );
    assert_eq!(some.categories(), vec!["skills"]);
}
