//! YAML frontmatter parsing for SKILL.md files.
//!
//! Codex CLI requires YAML frontmatter with:
//! - `name`: max 100 characters
//! - `description`: max 500 characters
//!
//! Claude Code is more permissive and doesn't require frontmatter.

use serde::{Deserialize, Serialize};

/// Parsed frontmatter from a SKILL.md file.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillFrontmatter {
    /// Skill name (max 100 chars for Codex).
    pub name: Option<String>,
    /// Skill description (max 500 chars for Codex).
    pub description: Option<String>,
    /// Skill version (semver).
    #[serde(default)]
    pub version: Option<String>,
    /// Additional fields that may be present.
    #[serde(flatten)]
    pub extra: std::collections::HashMap<String, serde_norway::Value>,
}

/// Result of parsing frontmatter.
#[derive(Debug, Clone)]
pub struct ParsedSkill {
    /// Parsed frontmatter, if present.
    pub frontmatter: Option<SkillFrontmatter>,
    /// The markdown content after frontmatter.
    pub content: String,
    /// Raw frontmatter YAML string, if present.
    pub raw_frontmatter: Option<String>,
    /// Line number where content starts (1-indexed).
    pub content_start_line: usize,
}

/// Check if a skill file has frontmatter.
pub fn has_frontmatter(content: &str) -> bool {
    opening_fence_len(strip_bom(content).trim_start()).is_some()
}

/// Length of the opening fence line (with its line ending) when the first
/// line of `trimmed` is exactly `---`, trailing whitespace allowed. `----` and
/// `---foo` are not fences.
fn opening_fence_len(trimmed: &str) -> Option<usize> {
    let line_end = trimmed.find('\n').map_or(trimmed.len(), |i| i + 1);
    (trimmed[..line_end].trim_end() == "---").then_some(line_end)
}

/// Editors on Windows save UTF-8 with a leading byte-order mark, which
/// `trim_start` keeps because U+FEFF is not whitespace.
fn strip_bom(content: &str) -> &str {
    content.strip_prefix('\u{feff}').unwrap_or(content)
}

/// Split content into frontmatter and body sections.
///
/// Returns (frontmatter_yaml, body_content, content_start_line).
///
/// The returned block keeps whatever line endings the file used, minus the `\r`
/// of its final line. `str::lines` strips that `\r` from every other line, so
/// leaving it in made callers that rebuild the block line by line emit the
/// closing `---` on the same line as the last key.
pub fn split_frontmatter(content: &str) -> (Option<String>, String, usize) {
    let content = strip_bom(content);
    let trimmed = content.trim_start();

    let Some(fence_len) = opening_fence_len(trimmed) else {
        return (None, content.to_string(), 1);
    };

    // Count leading whitespace lines
    let leading_lines = content
        .lines()
        .take_while(|line| line.trim().is_empty())
        .count();

    // Drop only the opening fence's own line: blank lines after it belong to
    // the block, and an immediate `---` closes an empty block.
    let after_open = &trimmed[fence_len..];

    if let Some((end_pos, fence_end)) = find_closing_fence(after_open) {
        let block = &after_open[..end_pos];
        let yaml = block.strip_suffix('\r').unwrap_or(block);
        let after_fence = &after_open[fence_end..];
        let rest = after_fence.trim_start_matches(['\r', '\n']);

        // Opening fence, every block line (blank ones too), closing fence,
        // then the blank lines skipped before the body. The first newline
        // after the fence ends the fence's own line.
        let block_lines = after_open[..fence_end].matches('\n').count();
        let skipped = after_fence[..after_fence.len() - rest.len()]
            .matches('\n')
            .count();
        let content_start = leading_lines + 1 + block_lines + 1 + skipped.saturating_sub(1) + 1;

        (Some(yaml.to_string()), rest.to_string(), content_start)
    } else {
        // No closing ---, treat entire content as body
        (None, content.to_string(), 1)
    }
}

/// Finds the line that closes a frontmatter block: one that is exactly `---`,
/// apart from trailing whitespace or a CRLF `\r`. Returns the offset of the
/// newline before it and the offset just past the fence text.
///
/// A plain search for `\n---` also matched `----` or `--- text` inside a block
/// scalar and closed the block early. Matching on `\n` covers a CRLF fence too,
/// since its `\r` trails the previous line, and a `\r\n---` in the body of an
/// LF file is never mistaken for the fence.
fn find_closing_fence(after_open: &str) -> Option<(usize, usize)> {
    // An empty block: the fence is the very first line.
    let first_end = after_open.find('\n').unwrap_or(after_open.len());
    if after_open[..first_end].trim_end() == "---" {
        return Some((0, first_end));
    }
    let mut search_from = 0;
    while let Some(rel) = after_open[search_from..].find("\n---") {
        let newline = search_from + rel;
        let line_start = newline + 1;
        let line_end = after_open[line_start..]
            .find('\n')
            .map_or(after_open.len(), |i| line_start + i);
        if after_open[line_start..line_end].trim_end() == "---" {
            return Some((newline, line_end));
        }
        search_from = line_start;
    }
    None
}

/// 1-indexed file line of the top-level `key:` entry in the frontmatter
/// block, or `None` when the block or the key is absent.
pub(crate) fn frontmatter_key_line(content: &str, key: &str) -> Option<usize> {
    let content = strip_bom(content);
    let mut lines = content
        .lines()
        .enumerate()
        .skip_while(|(_, line)| line.trim().is_empty());
    let (_, open) = lines.next()?;
    if open.trim() != "---" {
        return None;
    }
    for (idx, line) in lines {
        if line.trim_end() == "---" {
            return None;
        }
        if line
            .strip_prefix(key)
            .is_some_and(|rest| rest.trim_start().starts_with(':'))
        {
            return Some(idx + 1);
        }
    }
    None
}

/// Parse YAML frontmatter from a skill file.
pub fn parse_frontmatter(content: &str) -> Result<ParsedSkill, String> {
    let (raw_yaml, body, content_start) = split_frontmatter(content);

    let frontmatter = if let Some(ref yaml) = raw_yaml {
        if yaml.trim().is_empty() {
            Some(SkillFrontmatter::default())
        } else {
            match serde_norway::from_str::<SkillFrontmatter>(yaml) {
                Ok(fm) => Some(fm),
                Err(e) => {
                    // Extract line/column info from serde_norway error if available
                    // The frontmatter starts at line 2 (after the opening ---),
                    // so we add 1 to account for the opening --- line
                    let error_msg = if let Some(loc) = e.location() {
                        let actual_line = loc.line() + 1; // +1 for opening ---
                        format!(
                            "Invalid YAML frontmatter at line {}, column {}: {}",
                            actual_line,
                            loc.column(),
                            e
                        )
                    } else {
                        format!("Invalid YAML frontmatter: {e}")
                    };
                    return Err(error_msg);
                }
            }
        }
    } else {
        None
    };

    Ok(ParsedSkill {
        frontmatter,
        content: body,
        raw_frontmatter: raw_yaml,
        content_start_line: content_start,
    })
}

/// Generate frontmatter YAML from a name and description.
pub fn generate_frontmatter(name: &str, description: &str) -> String {
    format!(
        "---\nname: {}\ndescription: {}\n---\n",
        yaml_scalar(name),
        yaml_scalar(description)
    )
}

/// Renders `text` as a YAML scalar that parses back to the same string.
///
/// Plain style is kept only for text that cannot be read as anything else:
/// a leading `-`, `*`, `[`, `"`, a ` #`, a `: ` or a bare `true` each change
/// what the parser sees. Everything else is double-quoted with escapes.
pub(crate) fn yaml_scalar(text: &str) -> String {
    let plain_safe = text.chars().next().is_some_and(char::is_alphabetic)
        && !text.ends_with(' ')
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " _.,()/-".contains(c))
        && !matches!(
            text.to_ascii_lowercase().as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "y" | "n"
        );
    if plain_safe {
        return text.to_string();
    }
    let mut quoted = String::with_capacity(text.len() + 2);
    quoted.push('"');
    for c in text.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if c.is_control() => quoted.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    /// `----` or `---foo` is a thematic break or text, not a fence; the sync
    /// adapters and token counter already require a whole `---` line.
    fn an_opener_that_is_not_exactly_three_dashes_is_not_frontmatter() {
        for content in ["----\nname: x\n---\nbody", "---foo\nname: x\n---\nbody"] {
            assert!(!has_frontmatter(content), "{content:?}");
            let (raw, body, line) = split_frontmatter(content);
            assert!(raw.is_none(), "{content:?}");
            assert_eq!(body, content);
            assert_eq!(line, 1);
        }
        assert!(has_frontmatter("---  \nname: x\n---\nbody"));
    }

    #[test]
    fn test_has_frontmatter() {
        assert!(has_frontmatter("---\nname: test\n---\n# Content"));
        assert!(has_frontmatter("  ---\nname: test\n---\n# Content"));
        assert!(!has_frontmatter("# No frontmatter"));
        assert!(!has_frontmatter("-- not quite"));
    }

    #[test]
    fn test_split_frontmatter() {
        let content = "---\nname: test\ndescription: A test skill\n---\n# Heading\nBody";
        let (yaml, body, line) = split_frontmatter(content);

        assert!(yaml.is_some());
        assert!(yaml.unwrap().contains("name: test"));
        assert!(body.starts_with("# Heading"));
        assert_eq!(line, 5);
    }

    /// `str::lines` strips the `\r` from every line except the last one, which
    /// has no `\n` after it. A caller that rebuilds the block line by line
    /// therefore emitted the closing `---` on the same line as the last key.
    #[test]
    fn split_frontmatter_drops_the_carriage_return_of_the_last_crlf_line() {
        let content = "---\r\nname: test\r\nmodel: x\r\n---\r\n\r\n# Body\r\n";
        let (yaml, body, line) = split_frontmatter(content);

        assert_eq!(yaml.as_deref(), Some("name: test\r\nmodel: x"));
        assert_eq!(body, "# Body\r\n");
        // 1 ---, 2 name, 3 model, 4 ---, 5 blank, 6 # Body
        assert_eq!(line, 6);
    }

    /// Only a line that is exactly `---` closes the block. A `----` rule or a
    /// `--- text` line inside a block scalar is YAML content, not the fence.
    #[test]
    fn split_frontmatter_closes_only_on_a_bare_fence_line() {
        let content =
            "---\nname: test\ndescription: |\n  intro\n----\n--- not a fence\n---\nBody\n";
        let (yaml, body, _) = split_frontmatter(content);

        assert_eq!(
            yaml.as_deref(),
            Some("name: test\ndescription: |\n  intro\n----\n--- not a fence")
        );
        assert_eq!(body, "Body\n");
    }

    #[test]
    fn split_frontmatter_accepts_a_fence_with_trailing_whitespace_or_cr() {
        let (yaml, body, _) = split_frontmatter("---\nname: a\n---  \nBody\n");
        assert_eq!(yaml.as_deref(), Some("name: a"));
        assert_eq!(body, "Body\n");

        let (yaml, body, _) = split_frontmatter("---\r\nname: a\r\n---\r\nBody\r\n");
        assert_eq!(yaml.as_deref(), Some("name: a"));
        assert_eq!(body, "Body\r\n");
    }

    /// A body that happens to contain `\r\n---` must not be mistaken for the
    /// closing delimiter of an LF-terminated block.
    #[test]
    fn split_frontmatter_closes_on_the_first_delimiter_not_the_crlf_one() {
        let content = "---\nname: test\n---\nBody\r\n--- a horizontal rule\n";
        let (yaml, body, _) = split_frontmatter(content);

        assert_eq!(yaml.as_deref(), Some("name: test"));
        assert_eq!(body, "Body\r\n--- a horizontal rule\n");
    }

    /// An agent file that starts with blank lines still has frontmatter, and the
    /// reported content line has to count those lines.
    #[test]
    fn split_frontmatter_allows_leading_blank_lines() {
        let content = "  \n  ---\nname: test\n---\nBody";
        let (yaml, body, line) = split_frontmatter(content);

        assert_eq!(yaml.as_deref(), Some("name: test"));
        assert_eq!(body, "Body");
        assert_eq!(line, 5);
    }

    /// An opening `---` with no closing one is not frontmatter, so the whole file
    /// is the body rather than a block that swallows it.
    #[test]
    fn split_frontmatter_without_a_closing_delimiter_returns_the_whole_body() {
        for content in [
            "---\nkey: val\n",
            "---\nname: test\ndescription: something\n\n# Body\nHere.\n",
        ] {
            let (yaml, body, line) = split_frontmatter(content);
            assert!(yaml.is_none(), "{content:?} has no closing delimiter");
            assert_eq!(body, content);
            assert_eq!(line, 1);
        }
    }

    #[test]
    fn test_split_no_frontmatter() {
        let content = "# Just markdown\nNo frontmatter here.";
        let (yaml, body, line) = split_frontmatter(content);

        assert!(yaml.is_none());
        assert_eq!(body, content);
        assert_eq!(line, 1);
    }

    #[test]
    fn test_parse_frontmatter() {
        let content = "---\nname: my-skill\ndescription: Does something useful\n---\n# My Skill";
        let parsed = parse_frontmatter(content).unwrap();

        assert!(parsed.frontmatter.is_some());
        let fm = parsed.frontmatter.unwrap();
        assert_eq!(fm.name, Some("my-skill".to_string()));
        assert_eq!(fm.description, Some("Does something useful".to_string()));
        assert!(parsed.content.starts_with("# My Skill"));
    }

    #[test]
    fn test_generate_frontmatter() {
        let fm = generate_frontmatter("test-skill", "A simple test skill");
        assert!(fm.contains("name: test-skill"));
        assert!(fm.contains("description: A simple test skill"));
        assert!(fm.starts_with("---\n"));
        assert!(fm.ends_with("---\n"));
    }

    #[test]
    fn test_generate_frontmatter_special_chars() {
        let fm = generate_frontmatter("skill:name", "Contains: colon");
        assert!(fm.contains("name: \"skill:name\""));
        assert!(fm.contains("description: \"Contains: colon\""));
    }

    #[test]
    fn generate_frontmatter_roundtrips_yaml_indicator_strings() {
        let cases = [
            "- first bullet",
            "**Bold** intro",
            "\"quoted\" name",
            "[draft] x",
            "back\\slash: \"q\"",
            "true",
            "123",
            "& anchor",
            "a #comment",
            "trailing space ",
            "line one\nline two",
            &"long text ".repeat(20),
        ];
        for text in cases {
            let generated = generate_frontmatter(text, text);
            let fm = parse_frontmatter(&generated)
                .unwrap_or_else(|e| panic!("{text:?} -> {generated:?}: {e}"))
                .frontmatter
                .unwrap();
            assert_eq!(fm.name.as_deref(), Some(text), "{generated:?}");
            assert_eq!(fm.description.as_deref(), Some(text), "{generated:?}");
        }
    }

    #[test]
    fn yaml_scalar_escapes_tab_and_carriage_return() {
        assert_eq!(yaml_scalar("a\tb\rc"), "\"a\\tb\\rc\"");
        for text in ["tab\there", "cr\rhere"] {
            let generated = generate_frontmatter(text, text);
            let fm = parse_frontmatter(&generated)
                .unwrap_or_else(|e| panic!("{text:?} -> {generated:?}: {e}"))
                .frontmatter
                .unwrap();
            assert_eq!(fm.name.as_deref(), Some(text), "{generated:?}");
        }
    }

    #[test]
    fn frontmatter_key_line_is_none_when_the_first_line_is_not_a_fence() {
        assert_eq!(
            frontmatter_key_line("# not a fence\nname: x\n", "name"),
            None
        );
    }

    #[test]
    fn frontmatter_key_line_is_none_when_an_unclosed_block_lacks_the_key() {
        assert_eq!(frontmatter_key_line("---\nname: x\n", "description"), None);
        assert_eq!(frontmatter_key_line("---\nname: x\n", "name"), Some(2));
    }

    #[test]
    fn frontmatter_after_a_utf8_bom_is_recognized() {
        let content = "\u{feff}---\nname: a\ndescription: b\n---\n# Body";
        assert!(has_frontmatter(content));
        let parsed = parse_frontmatter(content).unwrap();
        assert_eq!(parsed.frontmatter.unwrap().name.as_deref(), Some("a"));
        assert_eq!(parsed.content, "# Body");
    }

    // ============================================================
    // Dependency parsing tests
    // ============================================================

    #[test]
    fn unknown_frontmatter_keys_round_trip_through_the_yaml_crate() {
        let content = "---\nname: my-skill\ndescription: d\nmetadata:\n  tags: [a, \"b: c\"]\n  level: 2\n---\nBody";
        let fm = parse_frontmatter(content).unwrap().frontmatter.unwrap();
        let metadata = &fm.extra["metadata"];
        let rendered = serde_norway::to_string(metadata).unwrap();
        let reparsed: serde_norway::Value = serde_norway::from_str(&rendered).unwrap();
        assert_eq!(&reparsed, metadata);
        assert_eq!(metadata["tags"][1].as_str(), Some("b: c"));
        assert_eq!(metadata["level"].as_u64(), Some(2));
    }

    // ============================================================
    // Edge case tests
    // ============================================================

    // ============================================================
    // YAML parse error line/column info tests
    // ============================================================

    #[test]
    fn test_yaml_error_includes_line_column_for_invalid_syntax() {
        // Given frontmatter with invalid YAML syntax on line 3
        let content = r#"---
name: my-skill
description: [invalid: yaml
---
# Content"#;

        // When parsed
        let result = parse_frontmatter(content);

        // Then error should include line and column info
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("at line"),
            "Error should contain 'at line': {}",
            err
        );
        assert!(
            err.contains("column"),
            "Error should contain 'column': {}",
            err
        );
    }

    #[test]
    fn test_yaml_error_includes_line_column_for_invalid_indentation() {
        // Given frontmatter with invalid indentation
        let content = r#"---
name: my-skill
  description: bad indent
---
# Content"#;

        // When parsed
        let result = parse_frontmatter(content);

        // Then error should include line and column info
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("at line"),
            "Error should contain 'at line': {}",
            err
        );
    }

    #[test]
    fn test_yaml_error_includes_line_column_for_duplicate_key() {
        // Given frontmatter with duplicate keys
        let content = r#"---
name: first
name: duplicate
---
# Content"#;

        // When parsed
        let result = parse_frontmatter(content);

        // Then error should include line and column info
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert!(
            err.contains("at line"),
            "Error should contain 'at line': {}",
            err
        );
    }

    #[test]
    fn test_yaml_error_line_offset_accounts_for_opening_delimiter() {
        // Given frontmatter with error on first YAML line (line 2 of file)
        let content = r#"---
@invalid: yaml here
---
# Content"#;

        // When parsed
        let result = parse_frontmatter(content);

        // Then error should report line 2 (accounting for opening ---)
        assert!(result.is_err());
        let err = result.unwrap_err();
        // The error should be at line 2 (the line after ---)
        assert!(
            err.contains("at line 2"),
            "Error should be at line 2: {}",
            err
        );
    }

    #[test]
    fn test_yaml_error_with_location_info() {
        // Test that YAML parse errors include location information when available.
        // Most serde_norway errors include location info, which we format with
        // line offset to account for the opening --- delimiter.
        let content = "---\n: missing key\n---\n";
        let result = parse_frontmatter(content);
        assert!(result.is_err());
        let err = result.unwrap_err();
        // Should contain location info: "at line X, column Y"
        assert!(
            err.contains("Invalid YAML frontmatter at line"),
            "Error should include location: {}",
            err
        );
        assert!(
            err.contains("column"),
            "Error should include column info: {}",
            err
        );
    }

    #[test]
    fn test_yaml_error_format_consistency() {
        // Test that various YAML errors all produce consistent error formatting.
        // The primary format is: "Invalid YAML frontmatter at line X, column Y: {details}"
        // All errors should start with the "Invalid YAML frontmatter" prefix.
        let test_cases = [
            ("---\n: missing key\n---\n", "missing key"),
            ("---\nname: [\n---\n", "unclosed bracket"),
            ("---\n  bad indent\n---\n", "bad indentation"),
        ];

        for (content, case_name) in test_cases {
            let result = parse_frontmatter(content);
            assert!(
                result.is_err(),
                "Case '{}' should produce an error",
                case_name
            );
            let err = result.unwrap_err();
            assert!(
                err.starts_with("Invalid YAML frontmatter"),
                "Case '{}': Error should start with 'Invalid YAML frontmatter': {}",
                case_name,
                err
            );
        }
    }

    #[test]
    fn test_yaml_error_fallback_format() {
        // Test the fallback error format when serde_norway errors lack location info.
        // The fallback format is: "Invalid YAML frontmatter: {details}"
        //
        // Note: It's difficult to trigger the fallback path with real YAML because
        // serde_norway almost always provides location info for syntax errors.
        // This test verifies the format by constructing the expected message directly
        // and checking that errors conform to our prefix convention.
        //
        // The fallback path (line ~260) handles edge cases where e.location() returns None,
        // such as certain deserialization type errors or custom error scenarios.

        // We can't easily trigger a real error without location, but we can verify
        // that ALL error paths produce messages with the consistent prefix
        let malformed_yaml_cases = [
            // Type mismatch errors (description must be string, not integer)
            "---\nname: test\ndescription: 12345\n---\n",
            // Invalid boolean in optional field
            "---\nname: test\nversion: not-a-bool\n---\n",
        ];

        for content in malformed_yaml_cases {
            let result = parse_frontmatter(content);
            if let Err(err) = result {
                // Regardless of whether location info exists, prefix is consistent
                assert!(
                    err.starts_with("Invalid YAML frontmatter"),
                    "Error should start with 'Invalid YAML frontmatter': {}",
                    err
                );
            }
            // Note: some type mismatches may actually parse successfully if the
            // field is optional or accepts multiple types, so we don't assert is_err
        }
    }

    // ============================================================
    // Property-based tests (proptest)
    // ============================================================

    use proptest::prelude::*;

    proptest! {
        #[test]
        fn parse_frontmatter_never_panics_on_arbitrary_input(s in "\\PC*") {
            let _ = parse_frontmatter(&s);
        }

        #[test]
        fn parse_frontmatter_never_panics_on_binary_data(data in prop::collection::vec(any::<u8>(), 0..1024)) {
            if let Ok(s) = String::from_utf8(data) {
                let _ = parse_frontmatter(&s);
            }
        }

        #[test]
        fn valid_yaml_frontmatter_always_parses(
            name in "[a-z][a-z0-9-]{0,20}",
            desc in "[A-Za-z][A-Za-z0-9 ]{0,48}[A-Za-z0-9]",
        ) {
            let content = skrills_test_utils::skill_md(&name, &desc, "# Content\nBody.");
            let parsed = parse_frontmatter(&content).unwrap();
            let fm = parsed.frontmatter.unwrap();
            assert_eq!(fm.name, Some(name));
            assert_eq!(fm.description, Some(desc));
        }

        #[test]
        fn names_within_length_limit_pass_codex_validation(
            name in "[a-z][a-z0-9-]{0,98}",
            desc in "[A-Za-z][A-Za-z0-9]{0,49}",
        ) {
            let content = skrills_test_utils::skill_md(&name, &desc, "# Content\nBody.");
            let result = crate::codex::validate_codex(
                std::path::Path::new("test.md"),
                &content,
            );
            // Name is within 100 chars, desc within 500 chars, so no length errors
            let has_length_error = result.issues.iter().any(|i| {
                i.message.contains("exceeds maximum length")
            });
            assert!(!has_length_error);
        }

        #[test]
        fn descriptions_within_length_limit_pass_codex_validation(
            desc in "[A-Za-z][A-Za-z0-9]{0,498}",
        ) {
            let content = skrills_test_utils::skill_md("test-skill", &desc, "# Content\nBody.");
            let result = crate::codex::validate_codex(
                std::path::Path::new("test.md"),
                &content,
            );
            let has_desc_length_error = result.issues.iter().any(|i| {
                i.message.contains("'description' exceeds maximum length")
            });
            assert!(!has_desc_length_error);
        }

        #[test]
        fn split_frontmatter_never_panics(s in "\\PC*") {
            let _ = split_frontmatter(&s);
        }

        #[test]
        fn generate_frontmatter_roundtrips(
            name in "[a-z][a-z0-9-]{0,20}",
            desc in "[A-Za-z][A-Za-z0-9 ]{0,48}[A-Za-z0-9]",
        ) {
            let generated = generate_frontmatter(&name, &desc);
            let parsed = parse_frontmatter(&generated).unwrap();
            let fm = parsed.frontmatter.unwrap();
            assert_eq!(fm.name, Some(name));
            assert_eq!(fm.description, Some(desc));
        }
    }

    #[test]
    fn test_error_format_branches() {
        // Integration test verifying both error format branches exist in code.
        // This documents that we have two formats:
        // 1. With location: "Invalid YAML frontmatter at line X, column Y: {details}"
        // 2. Without location (fallback): "Invalid YAML frontmatter: {details}"
        //
        // Both share the "Invalid YAML frontmatter" prefix for consistent error handling.

        // Trigger an error that definitely has location info
        let content_with_syntax_error = "---\n{invalid yaml\n---\n";
        let result = parse_frontmatter(content_with_syntax_error);
        assert!(result.is_err());
        let err = result.unwrap_err();

        // Verify the error contains location info (the primary format)
        assert!(
            err.contains("at line") && err.contains("column"),
            "Syntax errors should include location: {}",
            err
        );

        // The fallback branch exists for edge cases - verify the code handles
        // both branches by checking the shared prefix
        assert!(err.starts_with("Invalid YAML frontmatter"));
    }

    #[test]
    fn empty_frontmatter_block_is_recognized() {
        let (yaml, body, line) = split_frontmatter("---\n---\nbody\n---\nmore\n");
        assert_eq!(yaml.as_deref(), Some(""));
        assert_eq!(body, "body\n---\nmore\n");
        assert_eq!(line, 3);
    }

    #[test]
    fn content_start_line_counts_blank_lines_around_the_fences() {
        let (yaml, body, line) = split_frontmatter("---\n\nname: a\n\n---\n\n\nBody");
        assert_eq!(yaml.as_deref(), Some("\nname: a\n"));
        assert_eq!(body, "Body");
        // 1 ---, 2 blank, 3 name, 4 blank, 5 ---, 6 blank, 7 blank, 8 Body
        assert_eq!(line, 8);
    }
}
