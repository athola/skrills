//! Common types for skill validation.

use crate::codex::{MAX_DESCRIPTION_LENGTH, MAX_NAME_LENGTH};
use crate::frontmatter::{frontmatter_key_line, parse_frontmatter, ParsedSkill};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Severity level for validation issues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Severity {
    /// Critical issue that prevents skill from working.
    Error,
    /// Issue that may cause problems but skill can still load.
    Warning,
    /// Suggestion for improvement.
    Info,
}

/// Target CLI for validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "clap", derive(clap::ValueEnum))]
pub enum ValidationTarget {
    /// Claude Code validation (permissive).
    Claude,
    /// Codex CLI validation (strict, requires frontmatter).
    Codex,
    /// GitHub Copilot CLI validation (strict, requires frontmatter).
    Copilot,
    /// All targets (Claude, Codex, and Copilot).
    All,
    /// Both Claude and Codex (legacy, use All for new code).
    Both,
}

/// A single validation issue found in a skill.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationIssue {
    /// Severity of the issue.
    pub severity: Severity,
    /// Target CLI affected.
    pub target: ValidationTarget,
    /// Human-readable message.
    pub message: String,
    /// Line number in the file (1-indexed), if applicable.
    pub line: Option<usize>,
    /// Suggested fix, if available.
    pub suggestion: Option<String>,
}

impl ValidationIssue {
    /// Create an error-level issue.
    pub fn error(target: ValidationTarget, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            target,
            message: message.into(),
            line: None,
            suggestion: None,
        }
    }

    /// Create a warning-level issue.
    pub fn warning(target: ValidationTarget, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            target,
            message: message.into(),
            line: None,
            suggestion: None,
        }
    }

    /// Create an info-level issue.
    pub fn info(target: ValidationTarget, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Info,
            target,
            message: message.into(),
            line: None,
            suggestion: None,
        }
    }

    /// Add a line number to the issue.
    pub fn with_line(mut self, line: usize) -> Self {
        self.line = Some(line);
        self
    }

    /// Attach `line` when it is known.
    pub(crate) fn with_optional_line(self, line: Option<usize>) -> Self {
        match line {
            Some(line) => self.with_line(line),
            None => self,
        }
    }

    /// Add a suggested fix to the issue.
    pub fn with_suggestion(mut self, suggestion: impl Into<String>) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }
}

/// Result of validating a single skill.
///
/// Validity flags are managed internally through `add_issue()` to ensure consistency.
/// Use the getter methods (`is_claude_valid()`, etc.) to check validity status.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ValidationResult {
    /// Path to the skill file.
    pub path: PathBuf,
    /// Skill name (from frontmatter or filename).
    pub name: String,
    /// Issues found during validation.
    pub issues: Vec<ValidationIssue>,
    /// Whether the skill is valid for Claude Code.
    /// Use `is_claude_valid()` for read access; modified only via `add_issue()`.
    #[doc(hidden)]
    pub claude_valid: bool,
    /// Whether the skill is valid for Codex CLI.
    /// Use `is_codex_valid()` for read access; modified only via `add_issue()`.
    #[doc(hidden)]
    pub codex_valid: bool,
    /// Whether the skill is valid for GitHub Copilot CLI.
    /// Use `is_copilot_valid()` for read access; modified only via `add_issue()`.
    #[doc(hidden)]
    pub copilot_valid: bool,
    /// The target this result was validated against. A flag for a target that
    /// was never checked stays `true`, so summaries consult this to avoid
    /// counting it as a pass. `None` means every target.
    #[serde(skip)]
    pub(crate) checked: Option<ValidationTarget>,
}

impl ValidationResult {
    /// Create a new validation result with no issues.
    pub fn new(path: PathBuf, name: String) -> Self {
        Self {
            path,
            name,
            issues: Vec::new(),
            claude_valid: true,
            codex_valid: true,
            copilot_valid: true,
            checked: None,
        }
    }

    /// Returns whether this result covers `target` (`Claude`, `Codex` or
    /// `Copilot`).
    pub fn was_checked(&self, target: ValidationTarget) -> bool {
        match self.checked {
            None | Some(ValidationTarget::All) => true,
            Some(ValidationTarget::Both) => {
                matches!(target, ValidationTarget::Claude | ValidationTarget::Codex)
            }
            Some(checked) => checked == target,
        }
    }

    /// Returns whether the skill is valid for Claude Code.
    #[inline]
    pub fn is_claude_valid(&self) -> bool {
        self.claude_valid
    }

    /// Returns whether the skill is valid for Codex CLI.
    #[inline]
    pub fn is_codex_valid(&self) -> bool {
        self.codex_valid
    }

    /// Returns whether the skill is valid for GitHub Copilot CLI.
    #[inline]
    pub fn is_copilot_valid(&self) -> bool {
        self.copilot_valid
    }

    /// Returns whether the skill is valid for all targets.
    #[inline]
    pub fn is_valid_for_all(&self) -> bool {
        self.claude_valid && self.codex_valid && self.copilot_valid
    }

    /// Add an issue to the result, updating validity flags if it's an error.
    pub fn add_issue(&mut self, issue: ValidationIssue) {
        if issue.severity == Severity::Error {
            match issue.target {
                ValidationTarget::Claude => self.claude_valid = false,
                ValidationTarget::Codex => self.codex_valid = false,
                ValidationTarget::Copilot => self.copilot_valid = false,
                ValidationTarget::Both => {
                    self.claude_valid = false;
                    self.codex_valid = false;
                }
                ValidationTarget::All => {
                    self.claude_valid = false;
                    self.codex_valid = false;
                    self.copilot_valid = false;
                }
            }
        }
        self.issues.push(issue);
    }

    /// Returns true if there are any error-level issues.
    pub fn has_errors(&self) -> bool {
        self.issues.iter().any(|i| i.severity == Severity::Error)
    }

    /// Returns the number of error-level issues.
    pub fn error_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Error)
            .count()
    }

    /// Returns the number of warning-level issues.
    pub fn warning_count(&self) -> usize {
        self.issues
            .iter()
            .filter(|i| i.severity == Severity::Warning)
            .count()
    }
}

/// The rules Codex and Copilot share: frontmatter with a bounded `name` and
/// `description`, and a body after it. `product` names the CLI in messages.
///
/// The parsed skill comes back when there is a body, for a target with rules
/// of its own about it.
pub(crate) fn validate_strict(
    path: &Path,
    content: &str,
    target: ValidationTarget,
    product: &str,
) -> (ValidationResult, Option<ParsedSkill>) {
    let name = crate::autofix::derive_name_from_path(path);
    let mut result = ValidationResult::new(path.to_path_buf(), name);
    let error = |message: String| ValidationIssue::error(target, message);

    let parsed = match parse_frontmatter(content) {
        Ok(p) => p,
        Err(e) => {
            result.add_issue(error(format!("Invalid YAML frontmatter: {e}")).with_line(1));
            return (result, None);
        }
    };
    let Some(fm) = &parsed.frontmatter else {
        result.add_issue(
            error(format!(
                "{product} requires YAML frontmatter with name and description"
            ))
            .with_suggestion(
                "Add frontmatter: ---\\nname: skill-name\\ndescription: Description\\n---",
            ),
        );
        return (result, None);
    };
    if let Some(n) = &fm.name {
        result.name = n.clone();
    }

    // Missing keys have no line to point at; present ones cite their own.
    let name_line = frontmatter_key_line(content, "name");
    let desc_line = frontmatter_key_line(content, "description");

    match &fm.name {
        None => result.add_issue(
            error("Missing required 'name' field".into())
                .with_suggestion("Add 'name: your-skill-name' to frontmatter"),
        ),
        Some(name) => {
            let len = name.chars().count();
            if len == 0 {
                result.add_issue(
                    error("'name' field cannot be empty".into()).with_optional_line(name_line),
                );
            } else if len > MAX_NAME_LENGTH {
                result.add_issue(
                    error(format!(
                        "'name' exceeds maximum length ({len} > {MAX_NAME_LENGTH} chars)"
                    ))
                    .with_optional_line(name_line),
                );
            }
            if name.contains(['\n', '\r']) {
                result.add_issue(
                    error("'name' cannot contain newlines".into()).with_optional_line(name_line),
                );
            }
        }
    }

    match &fm.description {
        None => result.add_issue(
            error("Missing required 'description' field".into()).with_suggestion(
                "Add 'description: Brief description of what the skill does' to frontmatter",
            ),
        ),
        Some(desc) => {
            let len = desc.chars().count();
            if len == 0 {
                result.add_issue(
                    error("'description' field cannot be empty".into())
                        .with_optional_line(desc_line),
                );
            } else if len > MAX_DESCRIPTION_LENGTH {
                result.add_issue(
                    error(format!(
                        "'description' exceeds maximum length ({len} > {MAX_DESCRIPTION_LENGTH} chars)"
                    ))
                    .with_optional_line(desc_line)
                    .with_suggestion("Shorten the description to 500 characters or less"),
                );
            }
        }
    }

    if parsed.content.trim().is_empty() {
        result.add_issue(error("Skill has no content after frontmatter".into()));
        return (result, None);
    }
    (result, Some(parsed))
}

/// Shared rule behind `is_codex_compatible` and `is_copilot_compatible`: the
/// skill parses, has a non-empty name and description within the given
/// lengths, and has a body after the frontmatter.
pub(crate) fn has_bounded_identity_and_body(
    content: &str,
    max_name_len: usize,
    max_description_len: usize,
) -> bool {
    let Ok(parsed) = parse_frontmatter(content) else {
        return false;
    };
    let Some(fm) = parsed.frontmatter else {
        return false;
    };
    let within = |field: &Option<String>, max: usize| {
        field
            .as_ref()
            .is_some_and(|value| !value.is_empty() && value.chars().count() <= max)
    };
    within(&fm.name, max_name_len)
        && within(&fm.description, max_description_len)
        && !parsed.content.trim().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    // ==========================================
    // ValidationIssue Tests (BDD style)
    // ==========================================

    mod validation_issue {
        use super::*;

        #[test]
        fn given_error_level_when_created_then_severity_is_error() {
            // Given/When
            let issue = ValidationIssue::error(ValidationTarget::Claude, "test error");

            // Then
            assert_eq!(issue.severity, Severity::Error);
            assert_eq!(issue.target, ValidationTarget::Claude);
            assert_eq!(issue.message, "test error");
            assert!(issue.line.is_none());
            assert!(issue.suggestion.is_none());
        }

        #[test]
        fn given_warning_level_when_created_then_severity_is_warning() {
            let issue = ValidationIssue::warning(ValidationTarget::Codex, "test warning");

            assert_eq!(issue.severity, Severity::Warning);
            assert_eq!(issue.target, ValidationTarget::Codex);
            assert_eq!(issue.message, "test warning");
        }

        #[test]
        fn given_info_level_when_created_then_severity_is_info() {
            let issue = ValidationIssue::info(ValidationTarget::Both, "test info");

            assert_eq!(issue.severity, Severity::Info);
            assert_eq!(issue.target, ValidationTarget::Both);
            assert_eq!(issue.message, "test info");
        }

        #[test]
        fn when_with_line_called_then_line_is_set() {
            let issue = ValidationIssue::error(ValidationTarget::Claude, "msg").with_line(42);

            assert_eq!(issue.line, Some(42));
        }

        #[test]
        fn when_with_suggestion_called_then_suggestion_is_set() {
            let issue =
                ValidationIssue::error(ValidationTarget::Claude, "msg").with_suggestion("fix it");

            assert_eq!(issue.suggestion, Some("fix it".to_string()));
        }

        #[test]
        fn when_chained_builders_then_all_fields_set() {
            let issue = ValidationIssue::warning(ValidationTarget::Both, "chained")
                .with_line(10)
                .with_suggestion("do this");

            assert_eq!(issue.severity, Severity::Warning);
            assert_eq!(issue.line, Some(10));
            assert_eq!(issue.suggestion, Some("do this".to_string()));
        }
    }

    // ==========================================
    // ValidationResult Tests (BDD style)
    // ==========================================

    mod validation_result {
        use super::*;

        #[test]
        fn given_new_result_when_created_then_valid_for_all_targets() {
            let result = ValidationResult::new("test.md".into(), "test".to_string());

            assert!(result.claude_valid);
            assert!(result.codex_valid);
            assert!(result.copilot_valid);
            assert!(result.issues.is_empty());
            assert_eq!(result.name, "test");
        }

        #[test]
        fn given_result_when_claude_error_added_then_claude_invalid() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());

            result.add_issue(ValidationIssue::error(
                ValidationTarget::Claude,
                "claude issue",
            ));

            assert!(!result.claude_valid);
            assert!(result.codex_valid);
            assert!(result.copilot_valid);
        }

        #[test]
        fn given_result_when_codex_error_added_then_codex_invalid() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());

            result.add_issue(ValidationIssue::error(
                ValidationTarget::Codex,
                "codex issue",
            ));

            assert!(result.claude_valid);
            assert!(!result.codex_valid);
            assert!(result.copilot_valid);
        }

        #[test]
        fn given_result_when_copilot_error_added_then_copilot_invalid() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());

            result.add_issue(ValidationIssue::error(
                ValidationTarget::Copilot,
                "copilot issue",
            ));

            assert!(result.claude_valid);
            assert!(result.codex_valid);
            assert!(!result.copilot_valid);
        }

        #[test]
        fn given_result_when_both_error_added_then_claude_and_codex_invalid() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());

            result.add_issue(ValidationIssue::error(ValidationTarget::Both, "both issue"));

            assert!(!result.claude_valid);
            assert!(!result.codex_valid);
            assert!(result.copilot_valid); // Both only affects Claude and Codex
        }

        #[test]
        fn given_result_when_all_error_added_then_all_invalid() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());

            result.add_issue(ValidationIssue::error(ValidationTarget::All, "all issue"));

            assert!(!result.claude_valid);
            assert!(!result.codex_valid);
            assert!(!result.copilot_valid);
        }

        #[test]
        fn given_result_when_warning_added_then_still_valid() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());

            result.add_issue(ValidationIssue::warning(
                ValidationTarget::All,
                "just a warning",
            ));

            assert!(result.claude_valid);
            assert!(result.codex_valid);
            assert!(result.copilot_valid);
        }

        #[test]
        fn given_result_when_info_added_then_still_valid() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());

            result.add_issue(ValidationIssue::info(ValidationTarget::All, "just info"));

            assert!(result.claude_valid);
            assert!(result.codex_valid);
            assert!(result.copilot_valid);
        }

        #[test]
        fn given_result_with_errors_when_has_errors_then_true() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());
            result.add_issue(ValidationIssue::error(ValidationTarget::Claude, "an error"));

            assert!(result.has_errors());
        }

        #[test]
        fn given_result_with_no_errors_when_has_errors_then_false() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());
            result.add_issue(ValidationIssue::warning(
                ValidationTarget::Claude,
                "a warning",
            ));

            assert!(!result.has_errors());
        }

        #[test]
        fn given_mixed_issues_when_error_count_then_counts_only_errors() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());
            result.add_issue(ValidationIssue::error(ValidationTarget::Claude, "error 1"));
            result.add_issue(ValidationIssue::warning(
                ValidationTarget::Claude,
                "warning",
            ));
            result.add_issue(ValidationIssue::error(ValidationTarget::Codex, "error 2"));
            result.add_issue(ValidationIssue::info(ValidationTarget::Both, "info"));

            assert_eq!(result.error_count(), 2);
        }

        #[test]
        fn given_mixed_issues_when_warning_count_then_counts_only_warnings() {
            let mut result = ValidationResult::new("test.md".into(), "test".to_string());
            result.add_issue(ValidationIssue::error(ValidationTarget::Claude, "error"));
            result.add_issue(ValidationIssue::warning(
                ValidationTarget::Claude,
                "warning 1",
            ));
            result.add_issue(ValidationIssue::warning(
                ValidationTarget::Codex,
                "warning 2",
            ));
            result.add_issue(ValidationIssue::warning(
                ValidationTarget::Both,
                "warning 3",
            ));
            result.add_issue(ValidationIssue::info(ValidationTarget::Both, "info"));

            assert_eq!(result.warning_count(), 3);
        }

        #[test]
        fn given_empty_result_when_counts_then_zero() {
            let result = ValidationResult::new("test.md".into(), "test".to_string());

            assert_eq!(result.error_count(), 0);
            assert_eq!(result.warning_count(), 0);
            assert!(!result.has_errors());
        }
    }

    // ==========================================
    // Severity and ValidationTarget Tests
    // ==========================================

    mod severity_and_target {
        use super::*;

        #[test]
        fn severity_equality_works() {
            assert_eq!(Severity::Error, Severity::Error);
            assert_ne!(Severity::Error, Severity::Warning);
            assert_ne!(Severity::Warning, Severity::Info);
        }

        #[test]
        fn validation_target_equality_works() {
            assert_eq!(ValidationTarget::Claude, ValidationTarget::Claude);
            assert_ne!(ValidationTarget::Claude, ValidationTarget::Codex);
            assert_ne!(ValidationTarget::Codex, ValidationTarget::Copilot);
            assert_ne!(ValidationTarget::Copilot, ValidationTarget::Both);
            assert_ne!(ValidationTarget::Both, ValidationTarget::All);
        }
    }

    // ==========================================
    // Property-based tests (proptest)
    // ==========================================

    mod proptest_properties {
        use super::*;
        use proptest::prelude::*;

        /// Strategy to generate an arbitrary Severity value.
        fn arb_severity() -> impl Strategy<Value = Severity> {
            prop_oneof![
                Just(Severity::Error),
                Just(Severity::Warning),
                Just(Severity::Info),
            ]
        }

        /// Strategy to generate an arbitrary ValidationTarget.
        fn arb_target() -> impl Strategy<Value = ValidationTarget> {
            prop_oneof![
                Just(ValidationTarget::Claude),
                Just(ValidationTarget::Codex),
                Just(ValidationTarget::Copilot),
                Just(ValidationTarget::Both),
                Just(ValidationTarget::All),
            ]
        }

        proptest! {
            #[test]
            fn add_issue_only_errors_change_validity(
                severity in arb_severity(),
                target in arb_target(),
                msg in "[a-zA-Z ]{1,40}",
            ) {
                let mut result = ValidationResult::new("test.md".into(), "test".to_string());
                let issue = match severity {
                    Severity::Error => ValidationIssue::error(target, &msg),
                    Severity::Warning => ValidationIssue::warning(target, &msg),
                    Severity::Info => ValidationIssue::info(target, &msg),
                };
                result.add_issue(issue);

                if severity != Severity::Error {
                    // Warnings and info never invalidate
                    assert!(result.is_claude_valid());
                    assert!(result.is_codex_valid());
                    assert!(result.is_copilot_valid());
                }
            }

            #[test]
            fn error_count_equals_number_of_errors_added(
                severities in prop::collection::vec(arb_severity(), 0..20),
            ) {
                let mut result = ValidationResult::new("test.md".into(), "test".to_string());
                let expected_errors = severities.iter()
                    .filter(|s| **s == Severity::Error)
                    .count();

                for sev in &severities {
                    let issue = match sev {
                        Severity::Error => ValidationIssue::error(ValidationTarget::Claude, "e"),
                        Severity::Warning => ValidationIssue::warning(ValidationTarget::Claude, "w"),
                        Severity::Info => ValidationIssue::info(ValidationTarget::Claude, "i"),
                    };
                    result.add_issue(issue);
                }

                assert_eq!(result.error_count(), expected_errors);
            }

            #[test]
            fn warning_count_equals_number_of_warnings_added(
                severities in prop::collection::vec(arb_severity(), 0..20),
            ) {
                let mut result = ValidationResult::new("test.md".into(), "test".to_string());
                let expected_warnings = severities.iter()
                    .filter(|s| **s == Severity::Warning)
                    .count();

                for sev in &severities {
                    let issue = match sev {
                        Severity::Error => ValidationIssue::error(ValidationTarget::Claude, "e"),
                        Severity::Warning => ValidationIssue::warning(ValidationTarget::Claude, "w"),
                        Severity::Info => ValidationIssue::info(ValidationTarget::Claude, "i"),
                    };
                    result.add_issue(issue);
                }

                assert_eq!(result.warning_count(), expected_warnings);
            }
        }
    }
}
