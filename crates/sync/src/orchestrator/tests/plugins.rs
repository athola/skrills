//! Plugin assets and the skills of plugins in a full mirror sync.

use super::*;

/// FieldSupport had no direction, so one bool meant "reads it" for one
/// adapter and "writes it" for another. cursor->claude plugin assets
/// passed the target gate (Claude declares plugin_assets), read nothing
/// through Cursor's default reader, wrote nothing through Claude's default
/// writer, and reported success.
#[test]
fn plugin_asset_direction_is_declared_per_adapter() {
    use crate::adapters::{ClaudeAdapter, CursorAdapter};

    let claude = ClaudeAdapter::with_root(std::path::PathBuf::from("/tmp/claude-x"));
    let cursor = CursorAdapter::with_root(std::path::PathBuf::from("/tmp/cursor-x"));

    assert!(
        claude.read_support().plugin_assets,
        "Claude owns the plugin cache and reads it"
    );
    assert!(
        !claude.write_support().plugin_assets,
        "Claude implements no plugin-asset writer"
    );
    assert!(
        cursor.write_support().plugin_assets,
        "Cursor receives the plugin mirror"
    );
    assert!(
        !cursor.read_support().plugin_assets,
        "Cursor implements no plugin-asset reader"
    );
}

/// The unimplemented direction must report why it did nothing rather than
/// coming back as a clean success, and it must blame the end that is
/// actually missing: here Cursor has no reader, while the Claude target is
/// fine.
#[test]
fn cursor_to_claude_plugin_assets_reports_the_source_cannot_read() {
    use crate::adapters::{ClaudeAdapter, CursorAdapter};

    let src = tempdir().unwrap();
    let dst = tempdir().unwrap();
    let orchestrator = SyncOrchestrator::new(
        CursorAdapter::with_root(src.path().to_path_buf()),
        ClaudeAdapter::with_root(dst.path().to_path_buf()),
    );

    let params = SyncParams {
        sync_plugin_assets: true,
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        ..Default::default()
    };
    let report = orchestrator.sync(&params).unwrap();

    assert_eq!(
        report.plugin_assets.written, 0,
        "nothing is written on an unimplemented direction"
    );
    let skipped = &report.plugin_assets.skipped;
    assert!(
        skipped.iter().any(|r| matches!(
            r,
            SkipReason::SourceCannotRead { field, source_agent }
                if field == "plugin_assets" && source_agent == "cursor"
        )),
        "the skip must name the source as the end with no reader, got {skipped:?}"
    );
    let description = skipped[0].description();
    assert!(
        description.contains("cursor") && !description.contains("target"),
        "the description must not blame the target, got {description:?}"
    );
    assert!(
        report.summary.contains(&description),
        "the summary must explain the skip, got {:?}",
        report.summary
    );
}

/// The CLI reaches adapters through `Box<dyn AgentAdapter>`. If the
/// blanket impl stops forwarding `read_support`/`write_support`, the
/// wrapper reports a direction the inner adapter does not implement and
/// the silent no-op comes back.
#[test]
fn boxed_adapter_forwards_directional_support() {
    use crate::adapters::{ClaudeAdapter, CursorAdapter};

    let claude: Box<dyn AgentAdapter> = Box::new(ClaudeAdapter::with_root(
        std::path::PathBuf::from("/tmp/claude-x"),
    ));
    let cursor: Box<dyn AgentAdapter> = Box::new(CursorAdapter::with_root(
        std::path::PathBuf::from("/tmp/cursor-x"),
    ));

    assert!(claude.read_support().plugin_assets);
    assert!(
        !claude.write_support().plugin_assets,
        "Box<dyn> must forward write_support to the inner adapter"
    );
    assert!(cursor.write_support().plugin_assets);
    assert!(
        !cursor.read_support().plugin_assets,
        "Box<dyn> must forward read_support to the inner adapter"
    );
}

/// The full plugin mirror already carries plugin skill bodies into
/// `plugins/local/<p>/skills/`, so syncing them flat as well writes every
/// plugin skill twice. Skills with no plugin origin are not in the mirror
/// and must still go to the flat directory.
#[test]
fn full_mirror_sync_skips_flat_copy_of_plugin_skills_but_keeps_the_rest() {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    seed_claude_root_with_plugin_and_local_skill(src_dir.path());

    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = crate::adapters::CursorAdapter::with_root(tgt_dir.path().to_path_buf());

    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        sync_skills: true,
        sync_plugin_assets: true,
        full_plugin_mirror: true,
        ..Default::default()
    };

    let report = SyncOrchestrator::new(source, target).sync(&params).unwrap();

    assert_eq!(
        report.skills.written, 1,
        "only the origin-less skill should be written flat, got {:?}",
        report.skills
    );
    assert!(
        tgt_dir.path().join("skills/local-only/SKILL.md").exists(),
        "a skill with no plugin origin still needs the flat copy"
    );
    assert!(
        !tgt_dir.path().join("skills/deep-work").exists(),
        "the plugin skill must not be duplicated into the flat directory"
    );
    assert!(
        tgt_dir
            .path()
            .join("plugins/local/my-plugin/skills/deep-work/SKILL.md")
            .exists(),
        "the plugin mirror must carry the plugin skill body"
    );
}

/// Runs a skills-and-mirror sync of the seeded root into a Cursor target
/// whose flat `skills/deep-work/SKILL.md` already holds `flat_copy`.
fn sync_over_flat_copy(flat_copy: &str, keep_versions: bool, dry_run: bool) -> (bool, SyncReport) {
    let src_dir = tempdir().unwrap();
    let tgt_dir = tempdir().unwrap();
    seed_claude_root_with_plugin_and_local_skill(src_dir.path());
    let flat = tgt_dir.path().join("skills/deep-work");
    fs::create_dir_all(&flat).unwrap();
    fs::write(flat.join("SKILL.md"), flat_copy).unwrap();

    let params = SyncParams {
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_agents: false,
        sync_hooks: false,
        sync_instructions: false,
        full_plugin_mirror: true,
        keep_versions,
        dry_run,
        ..Default::default()
    };
    let source = ClaudeAdapter::with_root(src_dir.path().to_path_buf());
    let target = crate::adapters::CursorAdapter::with_root(tgt_dir.path().to_path_buf());
    let report = SyncOrchestrator::new(source, target).sync(&params).unwrap();
    (flat.exists(), report)
}

/// Builds before 0.9.1 copied plugin skills flat with the frontmatter
/// stripped. Cursor cannot load those, and the mirror now carries the skill.
#[test]
fn full_mirror_sync_removes_a_legacy_flat_copy_of_a_plugin_skill() {
    let (exists, report) = sync_over_flat_copy("Old description\n# Deep work\n", false, false);
    assert!(!exists, "{:?}", report.skills.warnings);
}

#[test]
fn full_mirror_sync_keeps_a_flat_skill_the_user_wrote() {
    let mine = "---\nname: deep-work\ndescription: Mine\n---\n# Mine\n";
    let (exists, report) = sync_over_flat_copy(mine, false, false);
    assert!(exists, "{:?}", report.skills.warnings);
}

/// Cursor lists the user's flat skill beside the plugin's skill of the
/// same name. Sync did not write it, so it stays, and the user is told.
#[test]
fn full_mirror_sync_names_a_flat_skill_the_user_wrote_beside_the_plugin_skill() {
    let mine = "---\nname: deep-work\ndescription: Mine\n---\n# Mine\n";
    for dry_run in [false, true] {
        let (exists, report) = sync_over_flat_copy(mine, false, dry_run);
        assert!(exists, "{:?}", report.skills);
        assert!(
            report
                .skills
                .action_needed
                .iter()
                .any(|item| item.contains("skills/deep-work")),
            "dry_run={dry_run}: {:?}",
            report.skills.action_needed
        );
    }
}

#[test]
fn full_mirror_sync_keeps_superseded_flat_copies_with_keep_versions_or_dry_run() {
    let legacy = "Old description\n# Deep work\n";
    assert!(sync_over_flat_copy(legacy, true, false).0);
    let (exists, report) = sync_over_flat_copy(legacy, false, true);
    assert!(exists, "a dry run removes nothing");
    assert!(
        report
            .skills
            .warnings
            .iter()
            .any(|w| w.contains("deep-work")),
        "the preview must name the copy it would remove: {:?}",
        report.skills.warnings
    );
}

/// A source that can read plugin assets paired with a target that cannot
/// write them is the other half of the gate; it must name the target.
#[test]
fn plugin_assets_to_target_without_writer_reports_unsupported() {
    use crate::adapters::{ClaudeAdapter, CopilotAdapter};

    let src = tempdir().unwrap();
    let dst = tempdir().unwrap();
    let orchestrator = SyncOrchestrator::new(
        ClaudeAdapter::with_root(src.path().to_path_buf()),
        CopilotAdapter::with_root(dst.path().to_path_buf()),
    );

    let params = SyncParams {
        sync_plugin_assets: true,
        sync_commands: false,
        sync_mcp_servers: false,
        sync_preferences: false,
        sync_skills: false,
        ..Default::default()
    };
    let report = orchestrator.sync(&params).unwrap();

    assert_eq!(report.plugin_assets.written, 0);
    assert!(
        report.plugin_assets.skipped.iter().any(|r| matches!(
            r,
            SkipReason::UnsupportedField { field, suggestion, .. }
                if field == "plugin_assets" && suggestion.contains("copilot")
        )),
        "the skip must name the target that cannot write, got {:?}",
        report.plugin_assets.skipped
    );
}

/// A target that names no mirrored skill may hold the only copy flat.
#[test]
fn a_target_naming_no_mirrored_skill_keeps_every_flat_copy() {
    use crate::adapters::traits::{FieldSupport, MockAgentAdapter};

    let src = tempdir().unwrap();
    let dst = tempdir().unwrap();
    seed_claude_root_with_plugin_and_local_skill(src.path());
    let mut target = MockAgentAdapter::new();
    let root = dst.path().to_path_buf();
    target.expect_name().return_const("mock".to_string());
    target.expect_config_root().returning(move || root.clone());
    target
        .expect_plugins_loaded_natively()
        .returning(std::collections::HashSet::new);
    target.expect_write_support().returning(|| FieldSupport {
        skills: true,
        plugin_assets: true,
        ..FieldSupport::default()
    });
    target
        .expect_write_skills()
        .returning(|_| Ok(WriteReport::default()));
    target
        .expect_remove_legacy_skill_folders()
        .returning(|_, _| Ok(WriteReport::default()));
    target
        .expect_write_plugin_assets_with()
        .returning(|_, _| Ok(WriteReport::default()));
    target
        .expect_mirrored_skill_folders()
        .returning(|_| std::collections::HashSet::new());
    target.expect_remove_flat_skill_copies().never();

    let report = SyncOrchestrator::new(ClaudeAdapter::with_root(src.path().to_path_buf()), target)
        .with_kill_switch_marker(None)
        .sync(&SyncParams {
            sync_skills: true,
            sync_plugin_assets: true,
            full_plugin_mirror: true,
            ..SyncParams::none()
        })
        .unwrap();

    assert!(report.success, "{report:?}");
}
