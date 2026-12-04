//! Agent frontmatter and tool restrictions.

use super::*;

#[test]
fn agents_translate_frontmatter_on_write() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());

    let agent_content = "---\nname: reviewer\nbackground: true\ntools: [Read, Write]\nisolation: worktree\nmodel: claude-sonnet-4-6\n---\n\nReview code thoroughly.\n";
    let agents = vec![make_command("reviewer", agent_content)];

    let report = adapter.write_agents(&agents).unwrap();
    assert_eq!(report.written, 1);

    let read_back = as_written(adapter.read_agents().unwrap());
    assert_eq!(read_back.len(), 1);
    let content = String::from_utf8_lossy(&read_back[0].content);
    assert!(
        content.contains("is_background: true"),
        "background should be renamed"
    );
    assert!(!content.contains("tools:"), "tools should be stripped");
    assert!(
        !content.contains("isolation:"),
        "isolation should be stripped"
    );
}

/// Cursor agents have no tool list, so a Claude agent limited to `Read` and
/// `Bash` became unrestricted without a word in the report. (One with no
/// write tool becomes `readonly` instead; see
/// `agent_without_write_tools_is_written_readonly`.)
#[test]
fn dropping_a_tool_restriction_is_reported() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let agents = vec![
        make_command(
            "reader",
            "---\nname: reader\ntools: Read, Bash\n---\nRead and run.\n",
        ),
        make_command("free", "---\nname: free\n---\nAnything.\n"),
    ];

    let report = adapter.write_agents(&agents).unwrap();

    assert_eq!(report.written, 2);
    assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
    assert!(report.warnings[0].contains("reader"));
}

// S5: Verify read_agents returns empty vec when agents directory doesn't exist
#[test]
fn agents_empty_directory() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let agents = adapter.read_agents().unwrap();
    assert!(
        agents.is_empty(),
        "read_agents should return empty vec when agents directory doesn't exist"
    );
}

fn written_agent(tmp: &TempDir, name: &str, frontmatter: &str) -> (String, WriteReport) {
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let content = format!("---\nname: {name}\n{frontmatter}---\n\nDo the work.\n");
    let report = adapter
        .write_agents(&[make_command(name, &content)])
        .unwrap();
    let on_disk = std::fs::read_to_string(tmp.path().join(format!("agents/{name}.md"))).unwrap();
    (on_disk, report)
}

/// Cursor agents have no tool list; `readonly` is the only restriction
/// (cursor.com/docs/context/subagents). An agent Claude kept from writing got
/// full write access in Cursor.
#[test]
fn agent_without_write_tools_is_written_readonly() {
    let tmp = TempDir::new().unwrap();
    let (on_disk, report) = written_agent(&tmp, "auditor", "tools: Read, Grep, Glob, WebFetch\n");

    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert_eq!(
        fields.get("readonly").and_then(|v| v.as_bool()),
        Some(true),
        "{on_disk}"
    );
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}

#[test]
fn agent_with_a_block_list_of_read_tools_is_written_readonly() {
    let tmp = TempDir::new().unwrap();
    let (on_disk, _) = written_agent(&tmp, "reader", "tools:\n  - Read\n  - Grep\n");

    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert_eq!(
        fields.get("readonly").and_then(|v| v.as_bool()),
        Some(true),
        "{on_disk}"
    );
}

#[test]
fn agent_with_a_write_tool_is_not_readonly() {
    let tmp = TempDir::new().unwrap();
    let (on_disk, report) = written_agent(&tmp, "committer", "tools: [Read, Bash(git:*)]\n");

    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert!(fields.get("readonly").is_none(), "{on_disk}");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("committer") && w.contains("tool")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn agent_without_a_tools_list_is_not_readonly() {
    let tmp = TempDir::new().unwrap();
    let (on_disk, report) = written_agent(&tmp, "generalist", "model: opus\n");

    let (fields, _) = cursor_skill_frontmatter(&on_disk);
    assert!(fields.get("readonly").is_none(), "{on_disk}");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}

/// The `readonly` added for Cursor stands in for `tools`; a sync back to
/// Claude restores `tools` and must not also carry `readonly`.
#[test]
fn agent_readonly_added_for_cursor_does_not_reach_claude() {
    let tmp = TempDir::new().unwrap();
    written_agent(&tmp, "auditor", "tools: Read, Grep\n");

    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let back = adapter.read_agents().unwrap();
    let back = String::from_utf8(back[0].content.clone()).unwrap();
    assert!(back.contains("tools: Read, Grep"), "{back}");
    assert!(!back.contains("readonly"), "{back}");
}
