use super::*;
use serde_json::json;
use tempfile::{tempdir, TempDir};

const AT: &str = "2026-12-01T10:00:00Z";

fn skill_call(id: &str, skill: &str) -> Value {
    json!({"type": "assistant", "timestamp": AT, "message": {"role": "assistant", "content": [
        {"type": "tool_use", "id": id, "name": "Skill", "input": {"skill": skill}}]}})
}

fn read_call(id: &str, path: &str) -> Value {
    json!({"type": "assistant", "timestamp": AT, "message": {"role": "assistant", "content": [
        {"type": "tool_use", "id": id, "name": "Read", "input": {"file_path": path}}]}})
}

/// The record that ends a tool call.
fn result(id: &str) -> Value {
    json!({"type": "user", "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": id}]}})
}

/// A skill preloaded into a subagent, or a command expanded in one.
fn preload(uuid: &str, name: &str) -> Value {
    json!({"type": "user", "isMeta": true, "uuid": uuid, "timestamp": AT,
        "message": {"role": "user", "content": [
            {"type": "text", "text": format!("<command-message>{name}</command-message>\n\
                <command-name>{name}</command-name>\n<skill-format>true</skill-format>")},
            {"type": "text", "text": "# Body"}]}})
}

fn slash(uuid: &str, name: &str) -> Value {
    json!({"type": "user", "uuid": uuid, "timestamp": AT, "message": {"role": "user", "content":
        format!("<command-message>x</command-message>\n<command-name>{name}</command-name>")}})
}

fn expansion() -> Value {
    json!({"type": "user", "isMeta": true, "timestamp": AT,
        "message": {"role": "user", "content": [{"type": "text", "text": "# Body"}]}})
}

fn compaction() -> Value {
    json!({"type": "system", "subtype": "compact_boundary"})
}

fn reattached(skills: &[&str]) -> Value {
    let skills: Vec<Value> = skills.iter().map(|name| json!({"name": name})).collect();
    json!({"type": "attachment", "attachment": {"type": "invoked_skills", "skills": skills}})
}

fn codex_call(id: &str, command: &str) -> Value {
    json!({"type": "response_item", "timestamp": AT, "payload": {"type": "function_call",
        "name": "exec_command", "call_id": id, "arguments": json!({"cmd": command}).to_string()}})
}

fn write(home: &TempDir, file: &str, entries: &[Value]) {
    let path = home.path().join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    std::fs::write(path, lines.join("\n")).unwrap();
}

fn scan(home: &TempDir) -> Vec<SkillLoad> {
    let mut all = Vec::new();
    LoadScanner::default()
        .scan(home.path(), |loads| {
            all.extend_from_slice(loads);
            Ok(())
        })
        .unwrap();
    all
}

fn claude(entries: &[Value]) -> Vec<String> {
    let home = tempdir().unwrap();
    write(&home, ".claude/projects/p/s1.jsonl", entries);
    scan(&home).into_iter().map(|load| load.skill).collect()
}

fn codex(entries: &[Value]) -> Vec<String> {
    let home = tempdir().unwrap();
    write(&home, ".codex/sessions/2026/12/01/r1.jsonl", entries);
    scan(&home).into_iter().map(|load| load.skill).collect()
}

#[test]
fn reload_while_still_loaded_is_a_duplicate() {
    assert_eq!(
        claude(&[
            skill_call("a", "p:x"),
            result("a"),
            skill_call("b", "p:x"),
            result("b"),
        ]),
        ["p:x"]
    );
}

#[test]
fn reload_after_a_compaction_dropped_the_skill_counts_again() {
    let entries = [
        skill_call("a", "p:x"),
        result("a"),
        compaction(),
        reattached(&["p:other"]),
        skill_call("b", "p:x"),
        result("b"),
    ];
    assert_eq!(claude(&entries), ["p:x", "p:x"]);
}

#[test]
fn skill_kept_by_a_compaction_is_still_loaded() {
    let entries = [
        skill_call("a", "p:x"),
        result("a"),
        compaction(),
        reattached(&["p:x"]),
        skill_call("b", "p:x"),
        result("b"),
    ];
    assert_eq!(claude(&entries), ["p:x"]);
}

#[test]
fn request_copies_are_not_loads() {
    let mut copy = skill_call("a", "p:x");
    copy["type"] = json!("api-request-blob");
    // The copy alone, so holding the skill cannot be what hides it.
    assert!(claude(&[copy]).is_empty());
}

#[test]
fn slash_command_that_expands_is_a_load() {
    assert_eq!(claude(&[slash("u", "/p:x"), expansion()]), ["p:x"]);
}

#[test]
fn slash_command_then_tool_call_for_one_skill_is_one_load() {
    let entries = [
        slash("u", "/p:x"),
        expansion(),
        skill_call("a", "p:x"),
        result("a"),
    ];
    assert_eq!(claude(&entries), ["p:x"]);
}

#[test]
fn built_in_slash_commands_are_not_loads() {
    let output = json!({"type": "user", "message": {"role": "user",
        "content": "<local-command-stdout>ok</local-command-stdout>"}});
    let local = json!({"type": "system", "subtype": "local_command"});
    let entries = [
        slash("u", "/model"),
        output,
        slash("v", "/clear"),
        local,
        expansion(),
    ];
    assert!(claude(&entries).is_empty());
}

#[test]
fn failed_tool_call_is_not_a_load_and_a_retry_is() {
    let failure = json!({"type": "user", "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "a", "is_error": true}]}});
    assert!(claude(&[skill_call("a", "p:x"), failure.clone()]).is_empty());
    let retried = [
        skill_call("a", "p:x"),
        failure,
        skill_call("b", "p:x"),
        result("b"),
    ];
    assert_eq!(claude(&retried), ["p:x"]);
}

#[test]
fn reading_an_installed_skill_file_is_a_load_but_a_source_file_is_not() {
    let entries = [
        read_call("a", "/h/.claude/skills/mine/SKILL.md"),
        result("a"),
        read_call("b", "/h/src/plugins/p/skills/edited/SKILL.md"),
        result("b"),
        read_call("c", "/h/r/.claude/worktrees/w/skills/edited/SKILL.md"),
        result("c"),
    ];
    assert_eq!(claude(&entries), ["mine"]);
}

#[test]
fn separate_sessions_and_subagents_are_separate_contexts() {
    let home = tempdir().unwrap();
    let root = ".claude/projects/p";
    write(
        &home,
        &format!("{root}/s1.jsonl"),
        &[skill_call("a", "x"), result("a")],
    );
    write(
        &home,
        &format!("{root}/s2.jsonl"),
        &[skill_call("b", "x"), result("b")],
    );
    write(
        &home,
        &format!("{root}/s1/subagents/agent-1.jsonl"),
        &[skill_call("c", "x"), result("c")],
    );
    let mut sessions: Vec<String> = scan(&home).into_iter().map(|l| l.session_id).collect();
    sessions.sort();
    assert_eq!(sessions, ["s1", "s1", "s2"]);
}

#[test]
fn forked_history_keeps_the_original_event_key() {
    let home = tempdir().unwrap();
    write(
        &home,
        ".claude/projects/p/s1.jsonl",
        &[skill_call("a", "x"), result("a")],
    );
    write(
        &home,
        ".claude/projects/p/s2.jsonl",
        &[skill_call("a", "x"), result("a")],
    );
    let loads = scan(&home);
    assert_eq!(loads.len(), 2);
    assert_eq!(loads[0].event_key, loads[1].event_key);
}

#[test]
fn codex_loads_skills_by_reading_them() {
    let path = "~/.codex/skills/plugins/cache/market/p/3.6.2/skills/x/SKILL.md";
    let entries = [
        codex_call("a", &format!("sed -n '1,200p' {path}")),
        codex_call("b", &format!("cat \"{path}\"")),
        json!({"type": "compacted", "payload": {}}),
        json!({"type": "event_msg", "payload": {"type": "context_compacted"}}),
        codex_call("c", &format!("cd /tmp && cat {path} | head -5")),
    ];
    assert_eq!(codex(&entries), ["p:x", "p:x"]);
}

/// Silencing stderr does not stop the file reaching the context.
#[test]
fn codex_read_with_stderr_redirected_is_a_load() {
    let path = "/h/.codex/skills/x/SKILL.md";
    for command in [
        format!("cat {path} 2>/dev/null"),
        format!("cat {path} 2> /dev/null"),
        format!("cat {path} 2>&1"),
    ] {
        assert_eq!(codex(&[codex_call("a", &command)]), ["x"], "{command}");
    }
    assert!(codex(&[codex_call("a", &format!("cat {path} >/tmp/copy"))]).is_empty());
}

#[test]
fn codex_searching_or_editing_a_skill_is_not_a_load() {
    let path = "/h/.codex/skills/x/SKILL.md";
    let entries = [
        codex_call("a", &format!("rg foo {path}")),
        codex_call("b", &format!("sed -i s/a/b/ {path}")),
        codex_call("c", &format!("cat > {path}")),
        codex_call("d", "cat /h/.codex/skills/*/SKILL.md"),
        codex_call("e", "cat /h/repo/skills/x/SKILL.md"),
    ];
    assert!(codex(&entries).is_empty());
}

#[test]
fn codex_command_may_be_an_argument_list() {
    let args = json!({"command": ["bash", "-lc", "cat /h/.codex/skills/x/SKILL.md"]});
    let call = json!({"type": "response_item", "payload": {"type": "function_call",
        "name": "shell", "call_id": "a", "arguments": args.to_string()}});
    assert_eq!(codex(&[call]), ["x"]);
}

#[test]
fn one_skill_has_one_identity_across_references() {
    for reference in [
        "superpowers:tdd",
        "/superpowers:tdd",
        "/h/.claude/plugins/cache/market/superpowers/3.6.2/skills/tdd/SKILL.md",
        "/h/.claude/plugins/cache/market/superpowers/0a1b2c3d4e5f/skills/tdd/SKILL.md",
        "~/.codex/skills-mirror/plugins/cache/superpowers/skills/tdd/SKILL.md",
        "skill://skrills/codex/plugins/cache/superpowers/skills/tdd/SKILL.md?resolve=true",
    ] {
        assert_eq!(skill_identity(reference), "superpowers:tdd", "{reference}");
    }
    for reference in [
        "mine",
        "~/.claude/skills/mine/SKILL.md",
        "/h/.codex/skills/mine/SKILL.md",
        "/h/.codex/plugins/cache/temp_git_17_ab/skills/mine/SKILL.md",
        "skill://skrills/codex/mine/SKILL.md",
    ] {
        assert_eq!(skill_identity(reference), "mine", "{reference}");
    }
}

#[test]
fn scanner_skips_unchanged_files_and_retries_a_failed_store() {
    let home = tempdir().unwrap();
    write(
        &home,
        ".claude/projects/p/s1.jsonl",
        &[skill_call("a", "x"), result("a")],
    );
    let mut scanner = LoadScanner::default();
    assert!(scanner
        .scan(home.path(), |_| anyhow::bail!("disk full"))
        .is_err());
    let mut calls = 0;
    for _ in 0..2 {
        scanner
            .scan(home.path(), |_| {
                calls += 1;
                Ok(())
            })
            .unwrap();
    }
    assert_eq!(calls, 1);
}

#[test]
fn missing_transcript_directories_are_no_loads() {
    assert!(scan(&tempdir().unwrap()).is_empty());
}

#[test]
fn preloaded_skill_is_a_load() {
    assert_eq!(claude(&[preload("u", "p:x")]), ["p:x"]);
}

/// A result seen later proves nothing about a scan made before it.
#[test]
fn tool_call_is_stored_only_once_its_result_is_seen() {
    let home = tempdir().unwrap();
    let file = ".claude/projects/p/s1.jsonl";
    write(&home, file, &[skill_call("a", "x")]);
    let mut scanner = LoadScanner::default();
    let mut stored = Vec::new();
    let scan = |scanner: &mut LoadScanner, stored: &mut Vec<SkillLoad>| {
        scanner
            .scan(home.path(), |loads| {
                stored.extend_from_slice(loads);
                Ok(())
            })
            .unwrap();
    };
    scan(&mut scanner, &mut stored);
    assert!(stored.is_empty(), "{stored:?}");
    let pending: Vec<&str> = scanner.unconfirmed().map(|l| l.skill.as_str()).collect();
    assert_eq!(pending, ["x"]);

    write(&home, file, &[skill_call("a", "x"), result("a")]);
    scan(&mut scanner, &mut stored);
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].event_key, "claude:a:x");
    assert_eq!(scanner.unconfirmed().count(), 0);
}

#[test]
fn an_abandoned_call_does_not_swallow_a_later_one() {
    assert_eq!(
        claude(&[skill_call("a", "x"), skill_call("b", "x"), result("b")]),
        ["x"]
    );
}

/// How far back "never used" can speak for, whether or not a skill was loaded.
#[test]
fn history_starts_at_the_first_record_of_each_cli() {
    let home = tempdir().unwrap();
    let said = |at: &str| json!({"type": "user", "timestamp": at, "message": {"content": "hi"}});
    write(
        &home,
        ".claude/projects/p/s1.jsonl",
        &[said("2026-01-02T00:00:00Z"), said("2026-01-03T00:00:00Z")],
    );
    write(
        &home,
        ".codex/sessions/r1.jsonl",
        &[json!({"type": "session_meta", "timestamp": "2025-01-01T00:00:00Z", "payload": {}})],
    );
    let mut scanner = LoadScanner::default();
    scanner.scan(home.path(), |_| Ok(())).unwrap();
    let mut starts: Vec<(&str, u64)> = scanner
        .history_starts()
        .map(|(harness, at)| (harness.as_str(), at))
        .collect();
    starts.sort();
    assert_eq!(
        starts,
        [("claude", 1_767_312_000), ("codex", 1_735_689_600)]
    );
}
