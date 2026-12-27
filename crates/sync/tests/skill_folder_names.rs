//! Every adapter writes a skill to the same on-disk folder (M14), and marks
//! each skill directory it writes as a skrills copy (M21).

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use skrills_sync::common::PluginOrigin;
use skrills_sync::{
    AgentAdapter, ClaudeAdapter, CodexAdapter, Command, CopilotAdapter, CursorAdapter,
};
use tempfile::TempDir;

const SYNCED_MARKER: &str = ".skrills-synced";

fn skill(name: &str) -> Command {
    let content = format!("---\nname: {name}\ndescription: test skill\n---\n# Body\n").into_bytes();
    Command {
        name: name.to_string(),
        content,
        hash: "unused".to_string(),
        source_path: PathBuf::from(format!("/src/{name}/SKILL.md")),
        modified: SystemTime::UNIX_EPOCH,
        modules: Vec::new(),
        content_format: Default::default(),
        plugin_origin: None,
    }
}

/// Each adapter under a fresh root, with the directory it writes skills to.
fn adapters(tmp: &Path) -> Vec<(Box<dyn AgentAdapter>, PathBuf)> {
    let root = |name: &str| tmp.join(name);
    vec![
        (
            Box::new(ClaudeAdapter::with_root(root("claude"))),
            root("claude").join("skills"),
        ),
        (
            Box::new(CodexAdapter::with_root(root("codex"))),
            root("codex").join(".agents/skills"),
        ),
        (
            Box::new(CopilotAdapter::with_root(root("copilot"))),
            root("copilot").join("skills"),
        ),
        (
            Box::new(CursorAdapter::with_root(root("cursor"))),
            root("cursor").join("skills"),
        ),
    ]
}

#[test]
fn every_adapter_writes_a_skill_to_the_same_folder() {
    let tmp = TempDir::new().unwrap();
    let skills = [skill("synced/abc/morning"), skill("a/b"), skill("ab")];

    for (adapter, dir) in adapters(tmp.path()) {
        let report = adapter.write_skills(&skills).unwrap();
        assert_eq!(report.written, 3, "{}: {report:?}", adapter.name());
        for folder in ["morning", "b", "ab"] {
            assert!(
                dir.join(folder).join("SKILL.md").is_file(),
                "{}: no {folder}/SKILL.md under {}",
                adapter.name(),
                dir.display()
            );
        }

        let mut names: Vec<String> = adapter
            .read_skills()
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        names.sort();
        assert_eq!(names, ["ab", "b", "morning"], "{}", adapter.name());
    }
}

#[test]
fn every_skill_directory_skrills_writes_carries_the_synced_marker() {
    let tmp = TempDir::new().unwrap();

    for (adapter, dir) in adapters(tmp.path()) {
        let user_dir = dir.join("mine");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::write(user_dir.join("SKILL.md"), "---\nname: mine\n---\n").unwrap();

        adapter.write_skills(&[skill("demo")]).unwrap();

        assert!(
            dir.join("demo").join(SYNCED_MARKER).is_file(),
            "{}: synced dir has no marker",
            adapter.name()
        );
        assert!(
            !user_dir.join(SYNCED_MARKER).exists(),
            "{}: user dir was marked",
            adapter.name()
        );
        assert_eq!(
            std::fs::read_to_string(user_dir.join("SKILL.md")).unwrap(),
            "---\nname: mine\n---\n"
        );

        // The marker is not a module: reading the copy back carries no trace of it.
        let demo = adapter
            .read_skills()
            .unwrap()
            .into_iter()
            .find(|s| s.name == "demo")
            .unwrap();
        assert!(
            demo.modules
                .iter()
                .all(|m| !m.relative_path.ends_with(SYNCED_MARKER)),
            "{}",
            adapter.name()
        );
    }
}

/// A dry run right after a real sync must preview no writes. Nested names
/// land in their leaf folder, so a preview that keyed by the full name
/// reported every nested skill as a phantom write (M17).
#[test]
fn dry_run_after_a_sync_previews_nested_skills_as_unchanged() {
    let tmp = TempDir::new().unwrap();
    let skills = [skill("synced/abc/morning"), skill("plain")];

    for (adapter, _) in adapters(tmp.path()) {
        adapter.write_skills(&skills).unwrap();
        let preview = adapter.preview_skills(&skills).unwrap();
        let name = adapter.name();
        // Cursor and Copilot rewrite content on write, so their preview
        // over-counts by design (see `preview_items`).
        if name == "claude" || name == "codex" {
            assert_eq!(preview.written, 0, "{name}: {preview:?}");
        }
    }
}

fn marker_body(dir: &Path) -> String {
    std::fs::read_to_string(dir.join(SYNCED_MARKER)).unwrap()
}

/// Codex records the copy as `api-review` and Claude as
/// `pensive:api-review`; the marker is what ties the two together.
#[test]
fn the_marker_names_the_plugin_a_skill_came_from() {
    let tmp = TempDir::new().unwrap();
    let mut from_plugin = skill("api-review");
    from_plugin.plugin_origin = Some(PluginOrigin {
        plugin_name: "pensive".into(),
        publisher: "market".into(),
        version: "1.0.0".into(),
    });
    let skills = [from_plugin, skill("own")];

    for (adapter, dir) in adapters(tmp.path()) {
        let plugin_copy = if adapter.name() == "cursor" {
            tmp.path()
                .join("cursor/plugins/local/pensive/skills/api-review")
        } else {
            dir.join("api-review")
        };
        // A marker from before the plugin was recorded.
        std::fs::create_dir_all(&plugin_copy).unwrap();
        std::fs::write(plugin_copy.join(SYNCED_MARKER), "written by skrills sync\n").unwrap();

        adapter.write_skills(&skills).unwrap();

        let plugin_lines = |body: String| -> Vec<String> {
            body.lines()
                .filter(|l| l.starts_with("plugin="))
                .map(str::to_string)
                .collect()
        };
        assert_eq!(
            plugin_lines(marker_body(&plugin_copy)),
            ["plugin=pensive"],
            "{}",
            adapter.name()
        );
        assert!(
            plugin_lines(marker_body(&dir.join("own"))).is_empty(),
            "{}",
            adapter.name()
        );
    }
}

/// A skill that moved out of its plugin is no longer the plugin's.
#[test]
fn the_marker_drops_a_plugin_the_skill_left() {
    let tmp = TempDir::new().unwrap();
    let codex = CodexAdapter::with_root(tmp.path().to_path_buf());
    let mut moved = skill("tool");
    moved.plugin_origin = Some(PluginOrigin {
        plugin_name: "pensive".into(),
        publisher: "market".into(),
        version: "1.0.0".into(),
    });
    codex.write_skills(&[moved.clone()]).unwrap();
    moved.plugin_origin = None;
    codex.write_skills(&[moved]).unwrap();

    let body = marker_body(&tmp.path().join(".agents/skills/tool"));
    assert!(!body.contains("plugin="), "{body}");
}

/// Writing through a linked marker would change the file it points to.
#[cfg(unix)]
#[test]
fn a_linked_marker_is_not_written_through() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join(".agents/skills/tool");
    std::fs::create_dir_all(&dir).unwrap();
    let outside = tmp.path().join("mine.txt");
    std::fs::write(&outside, "mine").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join(SYNCED_MARKER)).unwrap();
    let mut from_plugin = skill("tool");
    from_plugin.plugin_origin = Some(PluginOrigin {
        plugin_name: "pensive".into(),
        publisher: "market".into(),
        version: "1.0.0".into(),
    });

    CodexAdapter::with_root(tmp.path().to_path_buf())
        .write_skills(&[from_plugin])
        .unwrap();

    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "mine");
}
