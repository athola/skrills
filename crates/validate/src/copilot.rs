//! GitHub Copilot CLI skill validation.
//!
//! Copilot CLI has strict requirements similar to Codex:
//! - YAML frontmatter is required
//! - `name` field required (max 100 characters)
//! - `description` field required (max 500 characters)
//! - Content should be under 30,000 characters (warning)

use crate::common::{ValidationIssue, ValidationResult, ValidationTarget};
use std::path::Path;

/// Copilot's name and description limits are those of Codex.
pub use crate::codex::{MAX_DESCRIPTION_LENGTH, MAX_NAME_LENGTH};

/// Maximum recommended content length for Copilot skills.
///
/// # Rationale
///
/// The 30,000 character limit is based on practical token budget constraints:
/// - Copilot's context window must accommodate the skill content plus user prompts
/// - Skills exceeding this limit consume disproportionate context, leaving less
///   room for conversation history and code context
/// - Very large skills often indicate they should be split into focused sub-skills
///
/// This is a **warning** threshold, not a hard limit. Skills can exceed this but
/// will trigger a recommendation to consider splitting.
pub const MAX_CONTENT_LENGTH: usize = 30_000;

/// Validate a skill for Copilot CLI compatibility.
pub fn validate_copilot(path: &Path, content: &str) -> ValidationResult {
    let (mut result, parsed) =
        crate::common::validate_strict(path, content, ValidationTarget::Copilot, "Copilot CLI");
    let content_len = parsed.map_or(0, |skill| skill.content.len());
    if content_len > MAX_CONTENT_LENGTH {
        result.add_issue(
            ValidationIssue::warning(
                ValidationTarget::Copilot,
                format!(
                    "Content exceeds recommended limit ({} > {} chars)",
                    content_len, MAX_CONTENT_LENGTH
                ),
            )
            .with_suggestion("Consider breaking this skill into smaller, focused skills"),
        );
    }
    result
}

/// Check if a skill is Copilot-compatible.
pub fn is_copilot_compatible(content: &str) -> bool {
    crate::common::has_bounded_identity_and_body(content, MAX_NAME_LENGTH, MAX_DESCRIPTION_LENGTH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // ==========================================
    // Valid Skill Tests
    // ==========================================

    #[test]
    fn given_valid_skill_when_validated_then_copilot_valid() {
        let content =
            "---\nname: test-skill\ndescription: A test skill for validation\n---\n# Content\nBody here.";
        let result = validate_copilot(&PathBuf::from("test.md"), content);

        assert!(result.copilot_valid);
        assert_eq!(result.name, "test-skill");
        assert_eq!(result.error_count(), 0);
    }

    // ==========================================
    // Missing Frontmatter Tests
    // ==========================================

    #[test]
    fn given_missing_frontmatter_when_validated_then_copilot_invalid() {
        let content = "# No frontmatter\nJust content.";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("requires YAML frontmatter")));
    }

    #[test]
    fn given_missing_name_when_validated_then_copilot_invalid() {
        let content = "---\ndescription: Has description only\n---\n# Content";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("Missing required 'name'")));
    }

    #[test]
    fn given_missing_description_when_validated_then_copilot_invalid() {
        let content = "---\nname: has-name-only\n---\n# Content";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("Missing required 'description'")));
    }

    // ==========================================
    // Field Length Tests
    // ==========================================

    #[test]
    fn given_empty_name_when_validated_then_copilot_invalid() {
        let content = "---\nname: \"\"\ndescription: Test\n---\n# Content";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("cannot be empty")));
    }

    #[test]
    fn given_empty_description_when_validated_then_copilot_invalid() {
        let content = "---\nname: test\ndescription: \"\"\n---\n# Content";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("cannot be empty")));
    }

    #[test]
    fn given_name_with_newlines_when_validated_then_copilot_invalid() {
        let content = "---\nname: |\n  multi\n  line\ndescription: Test\n---\n# Content";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("cannot contain newlines")));
    }

    #[test]
    fn given_name_too_long_when_validated_then_copilot_invalid() {
        let long_name = "a".repeat(101);
        let content = skrills_test_utils::skill_md(&long_name, "Test", "# Content");
        let result = validate_copilot(&PathBuf::from("skill.md"), &content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("exceeds maximum length")));
    }

    #[test]
    fn given_description_too_long_when_validated_then_copilot_invalid() {
        let long_desc = "a".repeat(501);
        let content = skrills_test_utils::skill_md("test", &long_desc, "# Content");
        let result = validate_copilot(&PathBuf::from("skill.md"), &content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("exceeds maximum length")));
    }

    // ==========================================
    // Content Length Tests (Copilot-specific)
    // ==========================================

    #[test]
    fn given_content_exceeds_30000_chars_when_validated_then_warning_issued() {
        let long_content = "x".repeat(30_001);
        let content = format!(
            "---\nname: test\ndescription: Test skill\n---\n# Content\n{}",
            long_content
        );
        let result = validate_copilot(&PathBuf::from("skill.md"), &content);

        // Should still be valid (warning, not error)
        assert!(result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("exceeds recommended limit")));
    }

    #[test]
    fn given_content_under_30000_chars_when_validated_then_no_warning() {
        let content = "---\nname: test\ndescription: Test skill\n---\n# Content\nNormal content.";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(result.copilot_valid);
        assert!(!result
            .issues
            .iter()
            .any(|i| i.message.contains("exceeds recommended limit")));
    }

    // ==========================================
    // Boundary Condition Tests
    // ==========================================

    #[test]
    fn given_name_at_max_length_when_validated_then_copilot_valid() {
        let name = "a".repeat(100); // Exactly MAX_NAME_LENGTH
        let content = skrills_test_utils::skill_md(&name, "Test", "# Content");
        let result = validate_copilot(&PathBuf::from("skill.md"), &content);

        assert!(result.copilot_valid);
    }

    #[test]
    fn given_description_at_max_length_when_validated_then_copilot_valid() {
        let desc = "a".repeat(500); // Exactly MAX_DESCRIPTION_LENGTH
        let content = skrills_test_utils::skill_md("test", &desc, "# Content");
        let result = validate_copilot(&PathBuf::from("skill.md"), &content);

        assert!(result.copilot_valid);
    }

    // ==========================================
    // Empty Content Tests
    // ==========================================

    #[test]
    fn given_empty_content_when_validated_then_copilot_invalid() {
        let content = "---\nname: test\ndescription: Test\n---\n";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("no content after frontmatter")));
    }

    #[test]
    fn given_whitespace_only_content_when_validated_then_copilot_invalid() {
        let content = "---\nname: test\ndescription: Test\n---\n   \n\t\n  ";
        let result = validate_copilot(&PathBuf::from("skill.md"), content);

        assert!(!result.copilot_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("no content after frontmatter")));
    }

    // ==========================================
    // is_copilot_compatible Tests
    // ==========================================

    #[test]
    fn given_valid_skill_when_checking_compatibility_then_true() {
        assert!(is_copilot_compatible(
            "---\nname: test\ndescription: desc\n---\n# Content"
        ));
    }

    #[test]
    fn given_no_frontmatter_when_checking_compatibility_then_false() {
        assert!(!is_copilot_compatible("# No frontmatter"));
    }

    #[test]
    fn given_missing_description_when_checking_compatibility_then_false() {
        assert!(!is_copilot_compatible(
            "---\nname: test\n---\n# Missing desc"
        ));
    }

    #[test]
    fn given_missing_name_when_checking_compatibility_then_false() {
        assert!(!is_copilot_compatible(
            "---\ndescription: desc\n---\n# Missing name"
        ));
    }

    /// Codex and the Agent Skills spec count characters, not UTF-8 bytes.
    #[test]
    fn copilot_counts_name_and_description_length_in_characters() {
        let name = "и".repeat(MAX_NAME_LENGTH); // 2 bytes per char
        let desc = "あ".repeat(MAX_DESCRIPTION_LENGTH); // 3 bytes per char
        let content = skrills_test_utils::skill_md(&name, &desc, "# Content\nBody.");
        let result = validate_copilot(&PathBuf::from("skill.md"), &content);
        assert!(result.copilot_valid, "{:?}", result.issues);
        assert!(is_copilot_compatible(&content));

        let over = skrills_test_utils::skill_md("n", &format!("{desc}あ"), "# Content\nBody.");
        let result = validate_copilot(&PathBuf::from("skill.md"), &over);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("(501 > 500 chars)")));
    }
}
