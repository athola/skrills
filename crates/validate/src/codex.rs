//! Codex CLI skill validation.
//!
//! Codex CLI has strict requirements:
//! - YAML frontmatter is required
//! - `name` field required (max 100 characters)
//! - `description` field required (max 500 characters)

use crate::common::{ValidationResult, ValidationTarget};
use std::path::Path;

/// Maximum length for skill name in Codex.
pub const MAX_NAME_LENGTH: usize = 100;

/// Maximum length for skill description in Codex.
pub const MAX_DESCRIPTION_LENGTH: usize = 500;

/// Validate a skill for Codex CLI compatibility.
pub fn validate_codex(path: &Path, content: &str) -> ValidationResult {
    crate::common::validate_strict(path, content, ValidationTarget::Codex, "Codex CLI").0
}

/// Check if a skill is Codex-compatible.
pub fn is_codex_compatible(content: &str) -> bool {
    crate::common::has_bounded_identity_and_body(content, MAX_NAME_LENGTH, MAX_DESCRIPTION_LENGTH)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn test_valid_codex_skill() {
        let content = "---\nname: test-skill\ndescription: A test skill for validation\n---\n# Content\nBody here.";
        let result = validate_codex(&PathBuf::from("test.md"), content);

        assert!(result.codex_valid);
        assert_eq!(result.name, "test-skill");
        assert_eq!(result.error_count(), 0);
    }

    #[test]
    fn test_missing_frontmatter() {
        let content = "# No frontmatter\nJust content.";
        let result = validate_codex(&PathBuf::from("skill.md"), content);

        assert!(!result.codex_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("requires YAML frontmatter")));
    }

    #[test]
    fn test_missing_name() {
        let content = "---\ndescription: Has description only\n---\n# Content";
        let result = validate_codex(&PathBuf::from("skill.md"), content);

        assert!(!result.codex_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("Missing required 'name'")));
    }

    #[test]
    fn test_missing_description() {
        let content = "---\nname: has-name-only\n---\n# Content";
        let result = validate_codex(&PathBuf::from("skill.md"), content);

        assert!(!result.codex_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("Missing required 'description'")));
    }

    #[test]
    fn test_name_too_long() {
        let long_name = "a".repeat(101);
        let content = skrills_test_utils::skill_md(&long_name, "Test", "# Content");
        let result = validate_codex(&PathBuf::from("skill.md"), &content);

        assert!(!result.codex_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("exceeds maximum length")));
    }

    #[test]
    fn test_description_too_long() {
        let long_desc = "a".repeat(501);
        let content = skrills_test_utils::skill_md("test", &long_desc, "# Content");
        let result = validate_codex(&PathBuf::from("skill.md"), &content);

        assert!(!result.codex_valid);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("exceeds maximum length")));
    }

    #[test]
    fn test_is_codex_compatible() {
        assert!(is_codex_compatible(
            "---\nname: test\ndescription: desc\n---\n# Content"
        ));
        assert!(!is_codex_compatible("# No frontmatter"));
        assert!(!is_codex_compatible("---\nname: test\n---\n# Missing desc"));
        assert!(!is_codex_compatible(
            "---\ndescription: desc\n---\n# Missing name"
        ));
    }

    /// Codex and the Agent Skills spec count characters, not UTF-8 bytes.
    #[test]
    fn codex_counts_name_and_description_length_in_characters() {
        let name = "и".repeat(MAX_NAME_LENGTH); // 2 bytes per char
        let desc = "あ".repeat(MAX_DESCRIPTION_LENGTH); // 3 bytes per char
        let content = skrills_test_utils::skill_md(&name, &desc, "# Content\nBody.");
        let result = validate_codex(&PathBuf::from("skill.md"), &content);
        assert!(result.codex_valid, "{:?}", result.issues);
        assert!(is_codex_compatible(&content));

        let over = skrills_test_utils::skill_md("n", &format!("{desc}あ"), "# Content\nBody.");
        let result = validate_codex(&PathBuf::from("skill.md"), &over);
        assert!(result
            .issues
            .iter()
            .any(|i| i.message.contains("(501 > 500 chars)")));
    }

    #[test]
    fn length_issues_cite_the_line_of_their_key() {
        let content = format!(
            "---\nlicense: MIT\ndescription: d\nname: {}\n---\n# C",
            "a".repeat(101)
        );
        let result = validate_codex(&PathBuf::from("skill.md"), &content);
        let issue = result
            .issues
            .iter()
            .find(|i| i.message.contains("'name' exceeds"))
            .unwrap();
        assert_eq!(issue.line, Some(4));
        let missing = validate_codex(&PathBuf::from("skill.md"), "---\nname: n\n---\n# C");
        let issue = missing
            .issues
            .iter()
            .find(|i| i.message.contains("Missing required 'description'"))
            .unwrap();
        assert_eq!(issue.line, None);
    }
}
