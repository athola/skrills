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

/// The record that ends a Codex call, with the tool's output as text.
fn codex_result(id: &str, output: &str) -> Value {
    json!({"type": "response_item", "timestamp": AT, "payload": {
        "type": "function_call_output", "call_id": id, "output": output}})
}

const CODEX_OK: &str = "Chunk ID: 1a\nWall time: 0.05 seconds\nProcess exited with code 0\n\
    Original token count: 7\nOutput:\n# Body";

fn write(home: &TempDir, file: &str, entries: &[Value]) {
    let path = home.path().join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let lines: Vec<String> = entries.iter().map(Value::to_string).collect();
    std::fs::write(path, lines.join("\n")).unwrap();
}

fn scan(home: &TempDir) -> Vec<SkillLoad> {
    let mut all = Vec::new();
    LoadScanner::default()
        .scan_dirs(&CliDirs::new(home.path(), None, None), |loads| {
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

/// The skills loaded by `entries`, in which every call succeeds.
fn codex(entries: &[Value]) -> Vec<String> {
    let entries: Vec<Value> = entries
        .iter()
        .flat_map(|entry| {
            let result = text(&entry["payload"], "call_id").map(|id| codex_result(id, CODEX_OK));
            std::iter::once(entry.clone()).chain(result)
        })
        .collect();
    codex_log(&entries)
}

fn codex_log(entries: &[Value]) -> Vec<String> {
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
        .scan_dirs(&CliDirs::new(home.path(), None, None), |_| anyhow::bail!(
            "disk full"
        ))
        .is_err());
    let mut calls = 0;
    for _ in 0..2 {
        scanner
            .scan_dirs(&CliDirs::new(home.path(), None, None), |_| {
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
            .scan_dirs(&CliDirs::new(home.path(), None, None), |loads| {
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
    scanner
        .scan_dirs(&CliDirs::new(home.path(), None, None), |_| Ok(()))
        .unwrap();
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

fn codex_argv(argv: &[&str]) -> Value {
    json!({"type": "response_item", "payload": {"type": "function_call", "name": "shell",
        "call_id": "a", "arguments": json!({"command": argv}).to_string()}})
}

/// The status is in the header; what follows `Output:` is the file.
#[test]
fn a_failed_codex_read_is_not_a_load() {
    let call = codex_call("a", "cat /h/.codex/skills/x/SKILL.md");
    for (output, loads) in [
        (CODEX_OK, 1),
        ("Chunk ID: 1a\nWall time: 0.1 seconds\nProcess exited with code 1\nOutput:\nno such file", 0),
        ("Exit code: 1\nWall time: 0 seconds\nOutput:\nno such file", 0),
        ("Exit code: 0\nWall time: 0 seconds\nOutput:\nExit code: 1\n", 1),
        (r#"{"output":"no such file","metadata":{"exit_code":1,"duration_seconds":0.1}}"#, 0),
        (r#"{"output":"Body","metadata":{"exit_code":0,"duration_seconds":0.1}}"#, 1),
        ("exec_command failed for `cat`: CreateProcess", 0),
        // No status at all.
        ("# Body\nExit code: 1", 1),
        ("Chunk ID: 1a\nWall time: 1 seconds\nProcess running with session ID 7\nOutput:\n# Body", 1),
    ] {
        let found = codex_log(&[call.clone(), codex_result("a", output)]);
        assert_eq!(found.len(), loads, "{output}");
    }
    let mut parts = codex_result("a", "");
    parts["payload"]["output"] = json!([{"type": "input_text", "text": "Exit code: 2\nOutput:\n"}]);
    assert!(codex_log(&[call.clone(), parts]).is_empty());
    let mut refused = codex_result("a", "");
    refused["payload"]["output"] = json!({"content": "denied", "success": false});
    assert!(codex_log(&[call, refused]).is_empty());
}

#[test]
fn one_codex_call_can_read_several_skills() {
    let command = "cat ~/.codex/skills/x/SKILL.md ~/.codex/skills/y/SKILL.md";
    assert_eq!(codex(&[codex_call("a", command)]), ["x", "y"]);
}

#[test]
fn an_unfinished_codex_call_is_unconfirmed() {
    let home = tempdir().unwrap();
    let call = codex_call("a", "cat /h/.codex/skills/x/SKILL.md");
    write(&home, ".codex/sessions/r1.jsonl", &[call]);
    let mut scanner = LoadScanner::default();
    scanner
        .scan_dirs(&CliDirs::new(home.path(), None, None), |loads| {
            anyhow::bail!("stored {loads:?}")
        })
        .unwrap();
    let pending: Vec<&str> = scanner.unconfirmed().map(|l| l.skill.as_str()).collect();
    assert_eq!(pending, ["x"]);
}

#[test]
fn codex_reads_a_skill_from_its_own_directory() {
    for command in [
        "cd ~/.codex/skills/x && cat SKILL.md",
        "cd ~/.codex/skills/x; sed -n '1,200p' ./SKILL.md",
        "(cd ~/.codex/skills && cat x/SKILL.md)",
        "cd ~/.codex/skills/x/scripts && ls && cat ../SKILL.md",
        "cat \"$HOME/.codex/skills/x/SKILL.md\"",
        "sed -n '1,5p;7p' '/h/My Files/.codex/skills/x/SKILL.md'",
    ] {
        assert_eq!(codex(&[codex_call("a", command)]), ["x"], "{command}");
    }
    let mut call = codex_call("a", "");
    call["payload"]["arguments"] =
        json!(json!({"cmd": "cat SKILL.md", "workdir": "/h/.agents/skills/x"}).to_string());
    assert_eq!(codex(&[call]), ["x"]);
    for command in [
        "cd /h/repo/skills/x && cat SKILL.md",
        "cat SKILL.md; cd ~/.codex/skills/x",
        "cd ~/.codex/skills/x && cd /tmp && cat SKILL.md",
    ] {
        assert!(codex(&[codex_call("a", command)]).is_empty(), "{command}");
    }
}

/// PowerShell and cmd, as Codex runs them on Windows.
#[test]
fn codex_loads_skills_on_windows() {
    let path = r"C:\Users\Jane Doe\.codex\skills\x\SKILL.md";
    let get = format!("Get-Content -Raw \"{path}\"");
    for command in [
        get.clone(),
        format!("gc '{path}' | Select-Object -First 5"),
        format!("type \"{path}\""),
        r"Get-Content $env:USERPROFILE\.codex\skills\x\SKILL.md".to_string(),
        r"Set-Location C:\Users\j\.codex\skills\x; Get-Content SKILL.md".to_string(),
        r"powershell.exe -NoProfile -Command Get-Content C:\u\.codex\skills\x\SKILL.md".to_string(),
        r"cmd /c type C:\u\.codex\skills\x\SKILL.md".to_string(),
        format!("powershell.exe -Command \"Get-Content '{path}'\""),
    ] {
        assert_eq!(codex(&[codex_call("a", &command)]), ["x"], "{command}");
    }
    let powershell = r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe";
    for argv in [
        &[powershell, "-NoProfile", "-Command", &get][..],
        &["pwsh", "-c", &get],
        &["cmd.exe", "/C", "type", path],
        &["/bin/cat", "/h/.codex/skills/x/SKILL.md"],
        &["head", "-5", "/h/.codex/skills/x/SKILL.md"],
    ] {
        assert_eq!(codex(&[codex_argv(argv)]), ["x"], "{argv:?}");
    }
    let edit = format!("Set-Content \"{path}\" x");
    assert!(codex(&[codex_argv(&["pwsh", "-Command", &edit])]).is_empty());
}

/// Each layer is one more call on the stack.
#[test]
fn deeply_nested_shells_are_given_up_on() {
    let command = "pwsh -c ".repeat(100_000) + "cat /h/.codex/skills/x/SKILL.md";
    assert!(codex(&[codex_call("a", &command)]).is_empty());
}

/// Transcripts outgrow any limit on file size, and one line of a tool's output
/// must not cost the rest.
#[test]
fn a_huge_transcript_is_read_around_a_line_too_long_to_hold() {
    use std::io::{Seek, SeekFrom, Write};
    let home = tempdir().unwrap();
    let file = ".claude/projects/p/s1.jsonl";
    write(&home, file, &[skill_call("a", "x"), result("a"), json!({})]);
    let mut log = std::fs::File::options()
        .write(true)
        .open(home.path().join(file))
        .unwrap();
    // A hole, which reads as 257 MiB of zeros on one line.
    log.seek(SeekFrom::Start(257 * 1024 * 1024)).unwrap();
    write!(log, "\n{}\n{}\n", skill_call("b", "y"), result("b")).unwrap();
    drop(log);
    let loads: Vec<String> = scan(&home).into_iter().map(|load| load.skill).collect();
    assert_eq!(loads, ["x", "y"]);
}

/// The first session to store a shared record keeps it.
#[test]
fn the_original_session_is_stored_before_its_fork() {
    let home = tempdir().unwrap();
    let said = |at: &str| json!({"type": "user", "timestamp": at, "message": {"content": "hi"}});
    let shared = [skill_call("a", "x"), result("a")];
    let log = |first: &str| [&[said(first)], &shared[..]].concat();
    let age = |file: &str, minutes: u64| {
        std::fs::File::options()
            .write(true)
            .open(home.path().join(file))
            .unwrap()
            .set_modified(SystemTime::now() - std::time::Duration::from_secs(60 * minutes))
            .unwrap();
    };
    let (original, fork) = (
        ".claude/projects/p/s-original.jsonl",
        ".claude/projects/p/s-fork.jsonl",
    );
    write(&home, original, &log("2026-01-01T00:00:00Z"));
    write(&home, fork, &log("2026-01-02T00:00:00Z"));
    // The original went on after the fork ended.
    age(original, 1);
    age(fork, 10);
    let first = scan(&home).remove(0);
    assert_eq!(first.session_id, "s-original");
}

/// A fork that copies every record starts at the same time.
#[test]
fn of_two_sessions_with_one_start_the_file_created_first_is_the_original() {
    let home = tempdir().unwrap();
    let shared = [skill_call("a", "x"), result("a")];
    let original = ".claude/projects/p/z-original.jsonl";
    write(&home, original, &shared);
    std::thread::sleep(std::time::Duration::from_millis(30));
    write(&home, ".claude/projects/p/a-fork.jsonl", &shared);
    std::thread::sleep(std::time::Duration::from_millis(30));
    let path = home.path().join(original);
    if std::fs::metadata(&path).unwrap().created().is_err() {
        return; // This filesystem does not say.
    }
    let file = std::fs::File::options().append(true).open(&path).unwrap();
    file.set_modified(SystemTime::now()).unwrap();
    assert_eq!(scan(&home).remove(0).session_id, "z-original");
}

/// Sync writes `plugin=` into the marker of a plugin skill's copy.
#[test]
fn a_synced_copy_is_named_with_its_plugin() {
    let home = tempdir().unwrap();
    let marker = |skill: &str, text: &str| {
        let dir = home.path().join(".agents/skills").join(skill);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(".skrills-synced"), text).unwrap();
    };
    marker("api-review", "written by skrills sync\nplugin=pensive\n");
    marker("mine", "written by skrills sync\n");
    let log = [
        codex_call("a", "cat ~/.agents/skills/api-review/SKILL.md"),
        codex_result("a", CODEX_OK),
        codex_call("b", "cat ~/.agents/skills/mine/SKILL.md"),
        codex_result("b", CODEX_OK),
        codex_call("c", "cat ~/.agents/skills/unmarked/SKILL.md"),
        codex_result("c", CODEX_OK),
    ];
    write(&home, ".codex/sessions/r1.jsonl", &log);
    let loads = scan(&home);
    let names: Vec<&str> = loads.iter().map(|l| l.skill.as_str()).collect();
    assert_eq!(names, ["pensive:api-review", "mine", "unmarked"]);
    // The key stays what it was before the marker named a plugin.
    assert_eq!(loads[0].event_key, "codex:a:api-review");
}

/// `//server/share` is a network path on Windows, and looking for the marker
/// there would sign in to that server. Here it reads as a local path, which
/// shows whether the marker was looked for.
#[test]
fn a_marker_on_another_machine_is_not_looked_for() {
    let (home, other) = (tempdir().unwrap(), tempdir().unwrap());
    let dirs = CliDirs {
        home: home.path().to_path_buf(),
        claude: home.path().join(".claude"),
        codex: home.path().join(".codex"),
    };
    let copy = |root: &std::path::Path, prefix: &str| {
        let dir = root.join("skills/x");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SYNCED_MARKER), "plugin=pensive\n").unwrap();
        synced_copy(
            &format!("{prefix}{}", dir.join("SKILL.md").display()),
            &dirs,
        )
    };
    let found = SyncedCopy::Of("pensive".to_string());
    assert_eq!(copy(other.path(), ""), found);
    #[cfg(unix)]
    {
        assert_eq!(copy(other.path(), "/"), SyncedCopy::No);
        // A home directory can itself be on a server.
        assert_eq!(copy(home.path(), "/"), found);
    }
}

#[test]
fn unread_transcripts_are_listed_with_the_reason() {
    use std::io::{Seek, SeekFrom, Write};
    let home = tempdir().unwrap();
    let long = home.path().join(".claude/projects/p/long.jsonl");
    write(&home, ".claude/projects/p/long.jsonl", &[json!({})]);
    let mut log = std::fs::File::options().write(true).open(&long).unwrap();
    log.seek(SeekFrom::Start(MAX_LINE_BYTES + 100)).unwrap();
    writeln!(log).unwrap();
    drop(log);

    let mut scanner = LoadScanner::default();
    let list = |scanner: &mut LoadScanner| -> Vec<(PathBuf, String)> {
        scanner
            .scan_dirs(&CliDirs::new(home.path(), None, None), |_| Ok(()))
            .unwrap();
        let unread = scanner.unread();
        unread
            .map(|(p, why)| (p.to_path_buf(), why.to_string()))
            .collect()
    };
    let expected = [(
        long.clone(),
        "1 line(s) over 32 MiB were skipped".to_string(),
    )];
    assert_eq!(list(&mut scanner), expected);
    // Still listed though it has not changed and is not read again.
    assert_eq!(list(&mut scanner), expected);
    assert!(scanner.take_newly_read().is_empty());

    write(&home, ".claude/projects/p/long.jsonl", &[json!({})]);
    assert!(list(&mut scanner).is_empty());
}

#[cfg(unix)]
#[test]
fn an_unreadable_transcript_is_listed_until_a_retry_reads_it() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempdir().unwrap();
    let mode = |path: &Path, mode: u32| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let log = [skill_call("a", "x"), result("a")];
    write(&home, ".claude/projects/p/s1.jsonl", &log);
    write(&home, ".codex/sessions/2026/r1.jsonl", &[]);
    let file = home.path().join(".claude/projects/p/s1.jsonl");
    let dir = home.path().join(".codex/sessions/2026");
    mode(&file, 0o000);
    mode(&dir, 0o000);
    if std::fs::read(&file).is_ok() {
        mode(&dir, 0o755);
        return; // Root reads everything.
    }

    let mut scanner = LoadScanner::default();
    let mut stored = 0;
    let mut scan = |scanner: &mut LoadScanner| {
        scanner
            .scan_dirs(&CliDirs::new(home.path(), None, None), |loads| {
                stored += loads.len();
                Ok(())
            })
            .unwrap();
        (stored, scanner.unread().count())
    };
    assert_eq!(scan(&mut scanner), (0, 2));
    let listed: Vec<&Path> = scanner.unread().map(|(path, _)| path).collect();
    assert_eq!(listed, [file.as_path(), dir.as_path()]);
    mode(&file, 0o644);
    mode(&dir, 0o755);
    assert_eq!(scan(&mut scanner), (1, 0));
}

#[cfg(unix)]
#[test]
fn a_transcript_that_is_not_a_regular_file_is_listed() {
    let home = tempdir().unwrap();
    write(&home, ".claude/projects/p/s1.jsonl", &[]);
    let link = home.path().join(".claude/projects/p/s2.jsonl");
    std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
    let mut scanner = LoadScanner::default();
    scanner
        .scan_dirs(&CliDirs::new(home.path(), None, None), |_| Ok(()))
        .unwrap();
    let unread: Vec<_> = scanner.unread().collect();
    assert_eq!(unread, [(link.as_path(), "not a regular file")]);
}

/// A server restart must not read every transcript again.
#[test]
fn a_resumed_scanner_reads_only_what_was_not_finished_or_has_changed() {
    let home = tempdir().unwrap();
    let copy = home.path().join(".agents/skills/z");
    std::fs::create_dir_all(&copy).unwrap();
    std::fs::write(copy.join(".skrills-synced"), "written by skrills sync\n").unwrap();
    let project = ".claude/projects/p";
    let done = [skill_call("a", "done"), result("a")];
    write(&home, &format!("{project}/done.jsonl"), &done);
    write(
        &home,
        &format!("{project}/grows.jsonl"),
        &[skill_call("b", "b"), result("b")],
    );
    let open = [
        skill_call("c", "open"),
        result("c"),
        skill_call("d", "waits"),
    ];
    write(&home, &format!("{project}/open.jsonl"), &open);
    // Its plugin may be recorded by the next sync.
    let read = codex_call("e", "cat ~/.agents/skills/z/SKILL.md");
    write(
        &home,
        ".codex/sessions/r1.jsonl",
        &[read, codex_result("e", CODEX_OK)],
    );

    let mut scanner = LoadScanner::default();
    assert!(scanner
        .scan_dirs(&CliDirs::new(home.path(), None, None), |_| anyhow::bail!(
            "disk full"
        ))
        .is_err());
    assert!(scanner.take_newly_read().is_empty(), "nothing was stored");
    scanner
        .scan_dirs(&CliDirs::new(home.path(), None, None), |_| Ok(()))
        .unwrap();
    let read = scanner.take_newly_read();
    assert_eq!(read.len(), 2, "{read:?}");
    assert!(scanner.take_newly_read().is_empty());

    let grown = [
        skill_call("b", "b"),
        result("b"),
        skill_call("f", "new"),
        result("f"),
    ];
    write(&home, &format!("{project}/grows.jsonl"), &grown);
    let mut names = Vec::new();
    LoadScanner::resume(read)
        .scan_dirs(&CliDirs::new(home.path(), None, None), |loads| {
            names.extend(loads.iter().map(|load| load.skill.clone()));
            Ok(())
        })
        .unwrap();
    names.sort();
    assert_eq!(names, ["b", "new", "open", "z"]);
}

#[test]
fn transcripts_and_skills_are_found_in_custom_directories() {
    let home = tempdir().unwrap();
    let dirs = CliDirs::new(
        home.path(),
        Some(home.path().join("claude-cfg")),
        Some(home.path().join("codex-cfg")),
    );
    write(
        &home,
        "claude-cfg/projects/p/s1.jsonl",
        &[skill_call("a", "x"), result("a")],
    );
    let skill = dirs.codex.join("skills/y/SKILL.md");
    let log = [
        codex_call("b", &format!("cat {}", skill.display())),
        codex_result("b", CODEX_OK),
        codex_call(
            "c",
            &format!("cat {}", dirs.codex.join("notes/SKILL.md").display()),
        ),
        codex_result("c", CODEX_OK),
    ];
    write(&home, "codex-cfg/sessions/r1.jsonl", &log);
    // Not read: these directories are not in use.
    write(
        &home,
        ".claude/projects/p/old.jsonl",
        &[skill_call("d", "old"), result("d")],
    );
    let mut names = Vec::new();
    LoadScanner::default()
        .scan_dirs(&dirs, |loads| {
            names.extend(loads.iter().map(|load| load.skill.clone()));
            Ok(())
        })
        .unwrap();
    names.sort();
    assert_eq!(names, ["x", "y"]);
}

#[test]
fn every_name_a_skill_may_be_recorded_under_is_given() {
    let home = tempdir().unwrap();
    let names = |path: &str, frontmatter: Option<&str>| {
        let dirs = CliDirs::new(home.path(), Some(home.path().join("cfg")), None);
        skill_load_names(&home.path().join(path), frontmatter, &dirs)
    };
    let cached = ".claude/plugins/cache/m/p/1.0.0/skills/dir/SKILL.md";
    assert_eq!(names(cached, Some("title")), ["p:dir", "p:title"]);
    assert_eq!(names(cached, Some("dir")), ["p:dir"]);
    assert_eq!(names(cached, None), ["p:dir"]);

    assert_eq!(names("cfg/skills/dir/SKILL.md", None), ["dir"]);

    let copy = ".agents/skills/dir/SKILL.md";
    assert_eq!(names(copy, Some("title")), ["dir", "title"]);
    assert_eq!(names(copy, Some("p:dir")), ["dir", "p:dir"]);
    std::fs::create_dir_all(home.path().join(".agents/skills/dir")).unwrap();
    std::fs::write(
        home.path().join(".agents/skills/dir/.skrills-synced"),
        "plugin=p\n",
    )
    .unwrap();
    assert_eq!(
        names(copy, Some("title")),
        ["p:dir", "dir", "p:title", "title"]
    );
}
