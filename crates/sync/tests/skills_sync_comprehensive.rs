//! Integration tests for skill synchronization between Claude and Codex.
//!
//! These tests validate the CORE VALUE PROPOSITION of skrills: bidirectional
//! skill sync between Claude Code and Codex CLI.

use skrills_sync::{
    adapters::traits::AgentAdapter,
    adapters::{ClaudeAdapter, CodexAdapter},
    common::Command,
    orchestrator::{SyncOrchestrator, SyncParams},
};
use std::fs;
use std::path::PathBuf;
use tempfile::TempDir;

// =============================================================================
// Test Fixtures and Helpers
// =============================================================================

/// Test context for skill sync operations.
struct SkillSyncTestContext {
    #[allow(dead_code)]
    temp_dir: TempDir,
    claude_root: PathBuf,
    codex_root: PathBuf,
}

impl SkillSyncTestContext {
    fn new() -> anyhow::Result<Self> {
        let temp_dir = TempDir::new()?;
        let claude_root = temp_dir.path().join("claude");
        let codex_root = temp_dir.path().join("codex");

        fs::create_dir_all(&claude_root)?;
        fs::create_dir_all(&codex_root)?;

        Ok(Self {
            temp_dir,
            claude_root,
            codex_root,
        })
    }

    /// Create a Claude adapter with skills written to filesystem.
    fn claude_adapter_with_skills(&self, skills: Vec<Command>) -> ClaudeAdapter {
        let adapter = ClaudeAdapter::with_root(self.claude_root.clone());
        let skills_dir = adapter.config_root().join("skills");
        fs::create_dir_all(&skills_dir).unwrap();

        for skill in skills {
            let skill_path = skills_dir.join(format!("{}.md", skill.name));
            fs::write(skill_path, &skill.content).unwrap();
        }

        adapter
    }

    /// Create a Codex adapter with skills written to filesystem.
    fn codex_adapter_with_skills(&self, skills: Vec<Command>) -> CodexAdapter {
        let adapter = CodexAdapter::with_root(self.codex_root.clone());
        let skills_dir = adapter.config_root().join("skills");
        fs::create_dir_all(&skills_dir).unwrap();

        for skill in skills {
            let skill_path = skills_dir.join(format!("{}.md", skill.name));
            fs::write(skill_path, &skill.content).unwrap();
        }

        adapter
    }

    /// Create a skill valid for both Claude and Codex.
    fn universal_skill(name: &str, description: &str) -> Command {
        Command::new(
            name.to_string(),
            format!(
                "---\nname: {name}\ndescription: {description}\n---\n# {name}\n\nThis skill works on both CLIs."
            )
            .into_bytes(),
            PathBuf::from(format!("{name}.md")),
        )
    }
}

// =============================================================================
// Module: Basic Sync Operations (Claude <-> Codex)
// =============================================================================

#[cfg(test)]
mod basic_sync_tests {
    use super::*;

    #[test]
    fn given_claude_skills_when_sync_to_codex_then_skills_transferred() {
        // GIVEN: Claude has skills that are Codex-compatible
        let ctx = SkillSyncTestContext::new().unwrap();

        let claude_skills = vec![
            SkillSyncTestContext::universal_skill("code-review", "Reviews code quality"),
            SkillSyncTestContext::universal_skill("test-gen", "Generates unit tests"),
        ];

        let source = ctx.claude_adapter_with_skills(claude_skills);
        let target = ctx.codex_adapter_with_skills(vec![]);

        // WHEN: Syncing from Claude to Codex
        let params = SyncParams {
            sync_skills: true,
            sync_instructions: true,
            ..SyncParams::none()
        };

        let orchestrator = SyncOrchestrator::new(source, target);
        let report = orchestrator.sync(&params).unwrap();

        // THEN: Skills should be transferred to Codex
        assert_eq!(report.skills.written, 2, "Should write both skills");
        assert!(report.skills.skipped.is_empty(), "Should skip none");
        let shared = ctx.codex_root.join(".agents/skills");
        assert!(shared.join("code-review/SKILL.md").exists());
        assert!(shared.join("test-gen/SKILL.md").exists());
    }

    #[test]
    fn given_codex_skills_when_sync_to_claude_then_skills_transferred() {
        // GIVEN: Codex has skills (reverse direction)
        let ctx = SkillSyncTestContext::new().unwrap();

        let codex_skills = vec![
            SkillSyncTestContext::universal_skill("debugging", "Debug assistance"),
            SkillSyncTestContext::universal_skill("refactoring", "Code refactoring"),
        ];

        let source = ctx.codex_adapter_with_skills(codex_skills);
        let target = ctx.claude_adapter_with_skills(vec![]);

        // WHEN: Syncing from Codex to Claude
        let params = SyncParams {
            sync_skills: true,
            sync_instructions: true,
            ..SyncParams::none()
        };

        let orchestrator = SyncOrchestrator::new(source, target);
        let report = orchestrator.sync(&params).unwrap();

        // THEN: Skills should be transferred to Claude
        assert_eq!(report.skills.written, 2, "Should write both skills");
    }

    #[test]
    fn given_empty_source_when_sync_then_no_changes() {
        // GIVEN: Source has no skills
        let ctx = SkillSyncTestContext::new().unwrap();

        let target_skills = vec![SkillSyncTestContext::universal_skill(
            "existing",
            "Already exists",
        )];

        let source = ctx.claude_adapter_with_skills(vec![]);
        let target = ctx.codex_adapter_with_skills(target_skills);

        // WHEN: Syncing from empty source
        let params = SyncParams {
            dry_run: true,
            sync_skills: true,
            sync_instructions: true,
            ..SyncParams::none()
        };

        let orchestrator = SyncOrchestrator::new(source, target);
        let report = orchestrator.sync(&params).unwrap();

        // THEN: No skills written
        assert_eq!(report.skills.written, 0, "Should write no skills");
    }

    #[test]
    fn given_dry_run_when_sync_then_no_filesystem_changes() {
        // GIVEN: Source has skills to sync
        let ctx = SkillSyncTestContext::new().unwrap();

        let claude_skills = vec![
            SkillSyncTestContext::universal_skill("dry-run-1", "Test skill 1"),
            SkillSyncTestContext::universal_skill("dry-run-2", "Test skill 2"),
        ];

        let source = ctx.claude_adapter_with_skills(claude_skills);
        let target = ctx.codex_adapter_with_skills(vec![]);

        // WHEN: Syncing with dry_run enabled
        let params = SyncParams {
            dry_run: true,
            sync_skills: true,
            sync_instructions: true,
            ..SyncParams::none()
        };

        let orchestrator = SyncOrchestrator::new(source, target);
        let report = orchestrator.sync(&params).unwrap();

        // THEN: Report shows what would be written but target remains empty
        assert_eq!(report.skills.written, 2, "Should report 2 skills to write");

        // Codex skills go to `<root>/.agents/skills` for a `with_root` adapter;
        // a dry run must not create it.
        assert!(
            !ctx.codex_root.join(".agents/skills").exists(),
            "Target should remain empty in dry run"
        );
    }
}

// =============================================================================
// Module: Validation During Sync
// =============================================================================

// =============================================================================
// Module: Autofix Scenarios
// =============================================================================

// =============================================================================
// Module: Edge Cases and Boundary Conditions
// =============================================================================

// =============================================================================
// Module: Negative Testing (Failure Scenarios)
// =============================================================================

// =============================================================================
// Module: Quick Compatibility Check
// =============================================================================

// =============================================================================
// Module: Concurrent and Scale Tests
// =============================================================================

// =============================================================================
// Module: Case Sensitivity Tests
// =============================================================================
