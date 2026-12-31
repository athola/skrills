//! What the tests that run the `skrills` binary share.

use std::path::Path;
use std::process::Command;

/// The `skrills` binary with `HOME` at `home`, and none of the variables that
/// would point it at the developer's own files or change what it prints.
pub fn skrills_cmd(home: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_skrills"));
    command.env("HOME", home);
    for name in [
        "CLAUDE_CONFIG_DIR",
        "CODEX_HOME",
        "COPILOT_HOME",
        "RUST_LOG",
        "SKRILLS_AUTH_TOKEN",
        "SKRILLS_HTTP",
        "SKRILLS_INCLUDE_CLAUDE",
        "SKRILLS_INCLUDE_MARKETPLACE",
        "SKRILLS_MIRROR_SOURCE",
        "SKRILLS_OFFLINE",
        "SKRILLS_SKILL_DIR",
        "SKRILLS_SNAPSHOT_RETENTION_DAYS",
        "XDG_CACHE_HOME",
        "XDG_CONFIG_HOME",
    ] {
        command.env_remove(name);
    }
    command
}

/// A temp `HOME` whose `~/.claude/skills` holds one skill, `alpha`.
#[allow(dead_code)] // not every test binary needs it
pub fn home_with_one_skill() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let skill = home.path().join(".claude/skills/alpha/SKILL.md");
    std::fs::create_dir_all(skill.parent().unwrap()).unwrap();
    std::fs::write(
        skill,
        "---\nname: alpha\ndescription: A skill that validates for every target\n---\n# Alpha\n\nUse this skill.\n",
    )
    .unwrap();
    home
}
