//! A mirrored plugin's hooks/hooks.json, and the restart a prune of it
//! needs.

use super::*;

/// Mirrors `body` as the plugin's hooks file and returns what Cursor gets.
fn mirrored_plugin_hooks(tmp: &TempDir, body: &str) -> (serde_json::Value, WriteReport) {
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let report = adapter
        .write_plugin_assets(&[
            plugin_manifest("hooked"),
            plugin_hooks_asset("hooked", body),
        ])
        .unwrap();
    let path = tmp.path().join("plugins/local/hooked/hooks/hooks.json");
    let on_disk = std::fs::read_to_string(path).unwrap();
    let json = serde_json::from_str(&on_disk)
        .unwrap_or_else(|e| panic!("mirrored hooks.json is not JSON ({e}):\n{on_disk}"));
    (json, report)
}

const CLAUDE_PLUGIN_HOOKS: &str = r#"{
  "hooks": {
    "PostToolUse": [
      { "matcher": "Skill", "hooks": [
        { "type": "command", "command": "${CLAUDE_PLUGIN_ROOT}/hooks/watch.py", "timeout": 2 }
      ] }
    ],
    "SessionStart": [
      { "hooks": [ { "type": "command", "command": "$CLAUDE_PLUGIN_ROOT/hooks/start.sh" } ] }
    ]
  }
}"#;

/// Cursor plugin hooks are flat camelCase entries
/// (cursor.com/docs/reference/plugins); the Claude nested PascalCase file was
/// copied verbatim, so no plugin hook ever ran in Cursor.
#[test]
fn plugin_hooks_json_is_translated_to_cursor_events() {
    let tmp = TempDir::new().unwrap();
    let (hooks, _) = mirrored_plugin_hooks(&tmp, CLAUDE_PLUGIN_HOOKS);

    assert_eq!(hooks["version"], 1, "{hooks:#}");
    let post = hooks["hooks"]["postToolUse"].as_array().unwrap();
    assert_eq!(post.len(), 1, "{hooks:#}");
    assert_eq!(post[0]["matcher"], "Skill", "{hooks:#}");
    assert_eq!(post[0]["type"], "command", "{hooks:#}");
    assert_eq!(post[0]["timeout"], 2, "{hooks:#}");
    assert!(post[0].get("hooks").is_none(), "{hooks:#}");
    assert!(hooks["hooks"]["sessionStart"].is_array(), "{hooks:#}");
    assert!(hooks["hooks"].get("PostToolUse").is_none(), "{hooks:#}");
}

/// Cursor documents plugin-root expansion only for `mcp.json`, so hook
/// commands get the mirror's absolute path.
#[test]
fn plugin_hooks_json_points_commands_at_the_mirrored_plugin() {
    let tmp = TempDir::new().unwrap();
    let (hooks, _) = mirrored_plugin_hooks(&tmp, CLAUDE_PLUGIN_HOOKS);

    let root = skrills_discovery::slash_name(&tmp.path().join("plugins/local/hooked"));
    assert_eq!(
        hooks["hooks"]["postToolUse"][0]["command"],
        format!("{root}/hooks/watch.py"),
        "{hooks:#}"
    );
    assert_eq!(
        hooks["hooks"]["sessionStart"][0]["command"],
        format!("{root}/hooks/start.sh"),
        "{hooks:#}"
    );
}

#[test]
fn plugin_hooks_json_drops_events_cursor_lacks() {
    let tmp = TempDir::new().unwrap();
    let body = r#"{ "hooks": {
        "Notification": [ { "hooks": [ { "type": "command", "command": "notify" } ] } ],
        "Stop": [ { "hooks": [ { "type": "command", "command": "done" } ] } ]
    } }"#;
    let (hooks, report) = mirrored_plugin_hooks(&tmp, body);

    assert!(hooks["hooks"].get("Notification").is_none(), "{hooks:#}");
    assert!(hooks["hooks"].get("notification").is_none(), "{hooks:#}");
    assert_eq!(hooks["hooks"]["stop"][0]["command"], "done", "{hooks:#}");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("hooked") && w.contains("Notification")),
        "{:?}",
        report.warnings
    );
}

#[test]
fn plugin_hooks_json_already_in_cursor_form_is_kept() {
    let tmp = TempDir::new().unwrap();
    let body = r#"{ "version": 1, "hooks": {
        "afterFileEdit": [ { "command": "./scripts/format.sh", "matcher": "Write" } ]
    } }"#;
    let (hooks, report) = mirrored_plugin_hooks(&tmp, body);

    assert_eq!(
        hooks["hooks"]["afterFileEdit"],
        serde_json::json!([{ "command": "./scripts/format.sh", "matcher": "Write" }]),
        "{hooks:#}"
    );
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
}

#[test]
fn plugin_hooks_json_that_does_not_parse_is_copied_unchanged() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let body = "{ \"hooks\": { ,,, } }";
    let report = adapter
        .write_plugin_assets(&[
            plugin_manifest("hooked"),
            plugin_hooks_asset("hooked", body),
        ])
        .unwrap();

    let on_disk =
        std::fs::read_to_string(tmp.path().join("plugins/local/hooked/hooks/hooks.json")).unwrap();
    assert_eq!(on_disk, body);
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.contains("hooked") && w.contains("hooks.json")),
        "{:?}",
        report.warnings
    );
}

/// The unchanged check must compare against the translated file, or every
/// sync rewrites it.
#[test]
fn plugin_hooks_json_is_unchanged_on_a_second_sync() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().to_path_buf());
    let assets = [
        plugin_manifest("hooked"),
        plugin_hooks_asset("hooked", CLAUDE_PLUGIN_HOOKS),
    ];
    adapter.write_plugin_assets(&assets).unwrap();

    let again = adapter.write_plugin_assets(&assets).unwrap();
    assert_eq!(again.written, 0, "{again:?}");
}

/// Cursor names its tools `Shell` and `Write` (cursor.com/docs/hooks), so a
/// mirrored `Bash` or `Edit|MultiEdit` matcher never fired in a plugin hook.
#[test]
fn plugin_hooks_json_maps_claude_tool_matchers_to_cursor_tools() {
    let tmp = TempDir::new().unwrap();
    let body = r#"{"hooks": {
      "PreToolUse": [
        {"matcher": "Write|Edit|MultiEdit", "hooks": [{"type": "command", "command": "a"}]},
        {"matcher": "Bash", "hooks": [{"type": "command", "command": "b"}]},
        {"matcher": "Read|Grep|Glob", "hooks": [{"type": "command", "command": "c"}]},
        {"matcher": "mcp__.*", "hooks": [{"type": "command", "command": "d"}]}
      ],
      "SessionStart": [
        {"matcher": "startup|clear", "hooks": [{"type": "command", "command": "e"}]}
      ]
    }}"#;
    let (hooks, _) = mirrored_plugin_hooks(&tmp, body);

    let pre = hooks["hooks"]["preToolUse"].as_array().unwrap();
    let matchers: Vec<&str> = pre.iter().map(|e| e["matcher"].as_str().unwrap()).collect();
    assert_eq!(
        matchers,
        ["Write", "Shell", "Read|Grep|Glob", "mcp__.*"],
        "{hooks:#}"
    );
    assert_eq!(
        hooks["hooks"]["sessionStart"][0]["matcher"],
        "startup|clear"
    );
}

/// The plugin's hooks as Claude ships them, which the mirror rewrites into
/// Cursor's layout under `hooks/hooks.json`.
fn plugin_hooks(plugin: &str) -> crate::common::PluginAsset {
    crate::common::PluginAsset::new(
        plugin.to_string(),
        "market".to_string(),
        "1.0.0".to_string(),
        std::path::PathBuf::from("hooks/hooks.json"),
        br#"{"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": "python3 ${CLAUDE_PLUGIN_ROOT}/hooks/gate.py"}]}]}}"#.to_vec(),
        false,
    )
}

/// The action item naming the restart, if the report carries one.
fn restart_item(report: &WriteReport) -> Option<&String> {
    report
        .action_needed
        .iter()
        .find(|item| item.contains("Restart"))
}

/// A running Cursor window or agent session keeps the hooks it registered at
/// start. Pruning a mirror deletes the scripts those hooks run, so every
/// matching tool call in that session fails with "can't open file" until it
/// restarts, and nothing told the user why.
#[test]
fn pruning_a_mirror_with_hooks_asks_for_a_cursor_restart() {
    let tmp = TempDir::new().unwrap();
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_hooks("dup")])
        .unwrap();
    assert!(tmp
        .path()
        .join("cursor/plugins/local/dup/hooks/hooks.json")
        .exists());

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_hooks("dup")])
        .unwrap();

    assert!(!tmp.path().join("cursor/plugins/local/dup").exists());
    let notice = restart_item(&report).unwrap_or_else(|| panic!("{:?}", report.action_needed));
    assert!(notice.contains("dup"), "{notice}");
}

#[test]
fn pruning_a_stale_mirror_with_hooks_asks_for_a_cursor_restart() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().join("cursor"));
    adapter
        .write_plugin_assets(&[plugin_manifest("gone"), plugin_hooks("gone")])
        .unwrap();

    let report = adapter
        .write_plugin_assets(&[plugin_manifest("other")])
        .unwrap();

    assert!(!tmp.path().join("cursor/plugins/local/gone").exists());
    let notice = restart_item(&report).unwrap_or_else(|| panic!("{:?}", report.action_needed));
    assert!(notice.contains("gone"), "{notice}");
}

#[test]
fn pruning_a_mirror_without_hooks_needs_no_restart() {
    let tmp = TempDir::new().unwrap();
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    assert!(!tmp.path().join("cursor/plugins/local/dup").exists());
    assert_eq!(restart_item(&report), None, "{:?}", report.action_needed);
}

/// `--keep-versions` leaves the mirror and its hook scripts in place, so
/// running sessions keep working and need no restart.
#[test]
fn keeping_versions_leaves_hooks_and_needs_no_restart() {
    let tmp = TempDir::new().unwrap();
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_hooks("dup")])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets_with(
            &[plugin_manifest("dup"), plugin_hooks("dup")],
            &MirrorOptions {
                keep_versions: true,
            },
        )
        .unwrap();

    assert!(tmp
        .path()
        .join("cursor/plugins/local/dup/hooks/hooks.json")
        .exists());
    assert_eq!(restart_item(&report), None, "{:?}", report.action_needed);
}

/// A dry run names the restart the write would ask for.
#[test]
fn preview_of_a_prune_with_hooks_asks_for_a_cursor_restart() {
    let tmp = TempDir::new().unwrap();
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_hooks("dup")])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .preview_plugin_assets(&[plugin_manifest("dup"), plugin_hooks("dup")])
        .unwrap();

    assert!(tmp
        .path()
        .join("cursor/plugins/local/dup/hooks/hooks.json")
        .exists());
    let notice = restart_item(&report).unwrap_or_else(|| panic!("{:?}", report.action_needed));
    assert!(notice.contains("dup"), "{notice}");
}

#[test]
fn preview_of_a_stale_prune_with_hooks_asks_for_a_cursor_restart() {
    let tmp = TempDir::new().unwrap();
    let adapter = CursorAdapter::with_root(tmp.path().join("cursor"));
    adapter
        .write_plugin_assets(&[plugin_manifest("gone"), plugin_hooks("gone")])
        .unwrap();

    let report = adapter
        .preview_plugin_assets(&[plugin_manifest("other")])
        .unwrap();

    let notice = restart_item(&report).unwrap_or_else(|| panic!("{:?}", report.action_needed));
    assert!(notice.contains("gone"), "{notice}");
}

#[test]
fn preview_of_a_prune_without_hooks_needs_no_restart() {
    let tmp = TempDir::new().unwrap();
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .preview_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    assert_eq!(restart_item(&report), None, "{:?}", report.action_needed);
}

/// A mirror from before the ledger is pruned whole, hooks included.
#[test]
fn preview_of_an_unledgered_mirror_with_hooks_asks_for_a_cursor_restart() {
    let tmp = TempDir::new().unwrap();
    let mirror = tmp.path().join("cursor/plugins/local/gone");
    std::fs::create_dir_all(mirror.join("hooks")).unwrap();
    std::fs::write(mirror.join("hooks/hooks.json"), b"{}").unwrap();
    mark_as_mirrored(&mirror);

    let report = CursorAdapter::with_root(tmp.path().join("cursor"))
        .preview_plugin_assets(&[plugin_manifest("other")])
        .unwrap();

    let notice = restart_item(&report).unwrap_or_else(|| panic!("{:?}", report.action_needed));
    assert!(notice.contains("gone"), "{notice}");
}

/// A ledger that does not list `hooks/hooks.json` means sync did not write
/// it, so the prune leaves it and the hooks keep working.
#[test]
fn preview_of_a_prune_that_keeps_unlisted_hooks_needs_no_restart() {
    let tmp = TempDir::new().unwrap();
    let mirror = tmp.path().join("cursor/plugins/local/dup");
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();
    std::fs::create_dir_all(mirror.join("hooks")).unwrap();
    std::fs::write(mirror.join("hooks/hooks.json"), b"{}").unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .preview_plugin_assets(&[plugin_manifest("dup")])
        .unwrap();

    assert_eq!(restart_item(&report), None, "{:?}", report.action_needed);
}

/// Mirrors pruned for two reasons in one run share one restart item.
#[test]
fn imported_and_stale_prunes_share_one_restart_item() {
    let tmp = TempDir::new().unwrap();
    CursorAdapter::with_root(tmp.path().join("cursor"))
        .write_plugin_assets(&[
            plugin_manifest("dup"),
            plugin_hooks("dup"),
            plugin_manifest("gone"),
            plugin_hooks("gone"),
        ])
        .unwrap();

    let report = importing_adapter(&tmp, &["dup@market"])
        .write_plugin_assets(&[plugin_manifest("dup"), plugin_manifest("other")])
        .unwrap();

    let items: Vec<_> = report
        .action_needed
        .iter()
        .filter(|item| item.contains("Restart"))
        .collect();
    assert_eq!(items.len(), 1, "{items:?}");
    assert!(
        items[0].contains("dup") && items[0].contains("gone"),
        "{}",
        items[0]
    );
}
