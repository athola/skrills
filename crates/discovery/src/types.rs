use anyhow::Context;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

use crate::Result;

/// Represents the origin of a skill.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Hash, Deserialize)]
#[non_exhaustive]
pub enum SkillSource {
    /// Codex CLI skills directory (`~/.codex/skills`).
    Codex,
    /// Claude Code skills directory (`~/.claude/skills`).
    Claude,
    /// GitHub Copilot CLI skills directory (`~/.copilot/skills`).
    Copilot,
    /// Claude Code marketplace plugins (`~/.claude/plugins/marketplaces`).
    Marketplace,
    /// Claude Code plugin cache (`~/.claude/plugins/cache`).
    Cache,
    /// Codex mirror directory (`~/.codex/skills-mirror`).
    Mirror,
    /// Cursor skills (`~/.cursor/skills`) or a project rules directory (`.cursor/rules`).
    Cursor,
    /// Universal agent skills (`~/.agents/skills`).
    Agent,
    /// Extra user-specified directories (indexed).
    Extra(u32),
}

impl std::fmt::Display for SkillSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label())
    }
}

impl SkillSource {
    /// Returns a stable label for this source.
    pub fn label(&self) -> String {
        match self {
            SkillSource::Codex => "codex".into(),
            SkillSource::Claude => "claude".into(),
            SkillSource::Copilot => "copilot".into(),
            SkillSource::Cursor => "cursor".into(),
            SkillSource::Marketplace => "marketplace".into(),
            SkillSource::Cache => "cache".into(),
            SkillSource::Mirror => "mirror".into(),
            SkillSource::Agent => "agent".into(),
            SkillSource::Extra(n) => format!("extra{n}"),
        }
    }

    /// Whether another tool owns the files and replaces them on its next
    /// update: plugin marketplaces, the plugin cache and the Codex mirror.
    /// An edit there would be lost.
    pub fn is_managed(&self) -> bool {
        matches!(
            self,
            SkillSource::Marketplace | SkillSource::Cache | SkillSource::Mirror
        )
    }

    /// Returns a human-friendly location tag for diagnostics.
    ///
    /// - `global`: user-level shared skills (`~/.codex`, `~/.claude`, `~/.copilot`, mirror).
    /// - `universal`: cross-agent shared skills (`~/.agent`).
    /// - `project`: extra/user-specified directories.
    pub fn location(&self) -> &'static str {
        match self {
            SkillSource::Codex
            | SkillSource::Claude
            | SkillSource::Copilot
            | SkillSource::Marketplace
            | SkillSource::Cache
            | SkillSource::Mirror => "global",
            SkillSource::Cursor => "project",
            SkillSource::Agent => "universal",
            SkillSource::Extra(_) => "project",
        }
    }
}

/// Parses a string key into a `SkillSource` variant.
///
/// ```
/// use skrills_discovery::{parse_source_key, SkillSource};
///
/// assert_eq!(parse_source_key("mirror"), Some(SkillSource::Mirror));
/// assert_eq!(parse_source_key("copilot"), Some(SkillSource::Copilot));
/// assert_eq!(parse_source_key("unknown"), None);
/// ```
pub fn parse_source_key(key: &str) -> Option<SkillSource> {
    if key.eq_ignore_ascii_case("codex") {
        Some(SkillSource::Codex)
    } else if key.eq_ignore_ascii_case("claude") {
        Some(SkillSource::Claude)
    } else if key.eq_ignore_ascii_case("copilot") {
        Some(SkillSource::Copilot)
    } else if key.eq_ignore_ascii_case("marketplace") {
        Some(SkillSource::Marketplace)
    } else if key.eq_ignore_ascii_case("cache") {
        Some(SkillSource::Cache)
    } else if key.eq_ignore_ascii_case("mirror") {
        Some(SkillSource::Mirror)
    } else if key.eq_ignore_ascii_case("cursor") {
        Some(SkillSource::Cursor)
    } else if key.eq_ignore_ascii_case("agent") {
        Some(SkillSource::Agent)
    } else {
        // `extra<N>`, the label `SkillSource::Extra(N)` renders as.
        key.get(..5)
            .filter(|prefix| prefix.eq_ignore_ascii_case("extra"))
            .and_then(|_| key[5..].parse::<u32>().ok())
            .filter(|_| key[5..].bytes().all(|b| b.is_ascii_digit()))
            .map(SkillSource::Extra)
    }
}

/// Category of a hookify rule.
///
/// Serialized as the kebab-case manifest identifier (`"pre-commit"`), the
/// same string [`RuleCategory::as_str`] returns; the lowercase forms written
/// before (`"precommit"`) still deserialize.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuleCategory {
    /// Pre-commit hook rules.
    #[serde(alias = "precommit")]
    PreCommit,
    /// Post-commit hook rules.
    #[serde(alias = "postcommit")]
    PostCommit,
    /// Pre-push hook rules.
    #[serde(alias = "prepush")]
    PrePush,
    /// User-prompt-submit hook rules.
    #[serde(alias = "promptsubmit")]
    PromptSubmit,
    /// Notification hook rules.
    Notification,
    /// Other/custom hook rules.
    Other(String),
}

impl RuleCategory {
    /// Returns the kebab-case identifier (`"pre-commit"`, `"post-commit"`, etc.) used in rule manifests.
    pub fn as_str(&self) -> &str {
        match self {
            Self::PreCommit => "pre-commit",
            Self::PostCommit => "post-commit",
            Self::PrePush => "pre-push",
            Self::PromptSubmit => "prompt-submit",
            Self::Notification => "notification",
            Self::Other(s) => s,
        }
    }
}

impl std::fmt::Display for RuleCategory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Discovered hookify rule metadata.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuleMeta {
    /// Rule name.
    pub name: String,
    /// Path to the rule configuration file.
    pub path: PathBuf,
    /// Discovery source (e.g. "claude", "project").
    pub source: String,
    /// Rule category/trigger event.
    pub category: RuleCategory,
    /// Whether the rule is currently enabled.
    pub enabled: bool,
    /// Optional description of the rule.
    pub description: Option<String>,
    /// Command or script the rule executes.
    pub command: Option<String>,
}

/// Represents a root directory where skills are discovered, along with its associated source type.
#[derive(Debug, Clone)]
pub struct SkillRoot {
    /// The root directory path.
    pub root: PathBuf,
    /// The source type for skills in this root.
    pub source: SkillSource,
}

/// Metadata for a discovered skill.
///
/// Includes its name, file path, source of discovery, root directory, and content hash.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct SkillMeta {
    /// The skill name (from frontmatter or filename).
    pub name: String,
    /// Path to the SKILL.md file.
    pub path: PathBuf,
    /// The source where this skill was discovered.
    pub source: SkillSource,
    /// The root directory containing this skill.
    pub root: PathBuf,
    /// Content hash for change detection.
    pub hash: String,
    /// Optional description from frontmatter (cached for search).
    ///
    /// # Invariant
    ///
    /// When present (`Some`), the description MUST be non-empty after trimming.
    /// An empty or whitespace-only description should be stored as `None`.
    /// Use [`has_valid_description`](Self::has_valid_description) to check this invariant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional frontmatter `name` field (used for cross-root deduplication).
    ///
    /// When skills from different roots share the same frontmatter name and
    /// similar descriptions, they are treated as duplicates regardless of path.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontmatter_name: Option<String>,
}

impl SkillMeta {
    /// Returns `true` if this skill has a valid (non-empty) description.
    ///
    /// A description is considered valid if it is `Some` and contains
    /// non-whitespace characters. This enforces the invariant that
    /// `Some("")` or `Some("   ")` should not occur.
    ///
    /// # Examples
    ///
    /// ```
    /// use skrills_discovery::SkillMeta;
    /// use skrills_discovery::SkillSource;
    /// use std::path::PathBuf;
    ///
    /// let mut meta = SkillMeta {
    ///     name: "test".to_string(),
    ///     path: PathBuf::from("test.md"),
    ///     source: SkillSource::Claude,
    ///     root: PathBuf::from("/skills"),
    ///     hash: "abc123".to_string(),
    ///     description: Some("A helpful skill".to_string()),
    ///     frontmatter_name: None,
    /// };
    /// assert!(meta.has_valid_description());
    ///
    /// meta.description = Some("".to_string());
    /// assert!(!meta.has_valid_description());
    ///
    /// meta.description = None;
    /// assert!(!meta.has_valid_description());
    /// ```
    pub fn has_valid_description(&self) -> bool {
        self.description
            .as_ref()
            .is_some_and(|d| !d.trim().is_empty())
    }
}

/// Metadata for a discovered agent definition.
#[derive(Debug, Serialize, Clone)]
pub struct AgentMeta {
    /// The agent name.
    pub name: String,
    /// Path to the agent definition file.
    pub path: PathBuf,
    /// The source where this agent was discovered.
    pub source: SkillSource,
    /// The root directory containing this agent.
    pub root: PathBuf,
    /// Content hash for change detection.
    pub hash: String,
}

impl AgentMeta {
    /// Load and parse the agent configuration from the markdown file.
    ///
    /// Parses YAML frontmatter and extracts the system prompt content.
    ///
    /// An agent with no `name` in its frontmatter is named after its file
    /// stem (`agents/rev.md` is `rev`). A read failure is a
    /// [`DiscoveryError::Io`](crate::DiscoveryError::Io) and frontmatter
    /// that does not parse a
    /// [`DiscoveryError::InvalidYaml`](crate::DiscoveryError::InvalidYaml);
    /// both name the file.
    pub fn load_config(&self) -> Result<AgentConfig> {
        let content =
            fs::read_to_string(&self.path).map_err(|source| crate::DiscoveryError::Io {
                path: self.path.clone(),
                source,
            })?;
        let fallback_name = self
            .path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&self.name);
        let config = parse_agent(&content, fallback_name).map_err(|source| {
            crate::DiscoveryError::InvalidYaml {
                path: self.path.clone(),
                source,
            }
        })?;
        Ok(config)
    }

    /// Check if this agent requires local tool access.
    ///
    /// Returns `true` if the agent lists tools or has no `tools` key (which
    /// inherits every tool). Returns `false` only for an explicitly empty
    /// list (no tools).
    ///
    /// Note: This reads and parses the file; consider caching the result.
    pub fn requires_tools(&self) -> Result<bool> {
        let config = self.load_config()?;
        Ok(config.tools.as_ref().is_none_or(|t| !t.is_empty()))
    }
}

/// Model selection for agent configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentModel {
    /// Claude Sonnet model.
    Sonnet,
    /// Claude Opus model.
    Opus,
    /// Claude Haiku model.
    Haiku,
    /// Inherit model from parent context.
    Inherit,
    /// Unknown or custom model string.
    #[serde(untagged)]
    Other(String),
}

impl AgentModel {
    /// Returns the canonical model identifier (`"sonnet"`, `"opus"`, `"haiku"`, `"inherit"`) or the raw `Other` string.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Sonnet => "sonnet",
            Self::Opus => "opus",
            Self::Haiku => "haiku",
            Self::Inherit => "inherit",
            Self::Other(s) => s.as_str(),
        }
    }
}

impl std::fmt::Display for AgentModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Parsed configuration from an agent definition file.
///
/// This struct represents the fully parsed agent configuration, with
/// tools converted from comma-separated strings to vectors.
///
/// # Agent Definition Format
///
/// Agent files use YAML frontmatter followed by markdown content:
///
/// ```yaml
/// ---
/// name: code-reviewer
/// description: Reviews code for bugs and style issues
/// tools: Read, Grep, Glob
/// model: sonnet
/// permissionMode: default
/// skills: superpowers:code-review
/// ---
///
/// You are an expert code reviewer. Analyze the provided code for:
/// - Bugs and logic errors
/// - Style violations
/// - Security issues
/// ```
///
/// The `tools` and `skills` fields accept a comma-separated string or a YAML
/// list (`tools: [Read, Grep]`), and are parsed into `Vec<String>` in
/// `AgentConfig`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentConfig {
    /// Agent name.
    pub name: String,
    /// Agent description.
    pub description: String,
    /// Tools the agent can use. None = inherit all, Some([]) = none.
    pub tools: Option<Vec<String>>,
    /// Model to use.
    pub model: Option<AgentModel>,
    /// Permission mode: default, acceptEdits, bypassPermissions.
    pub permission_mode: Option<String>,
    /// Skills to auto-load for this agent.
    pub skills: Option<Vec<String>>,
    /// System prompt content (markdown after frontmatter).
    pub system_prompt: String,
}

/// Raw YAML frontmatter structure for agent files.
///
/// This intermediate struct handles the raw YAML parsing before
/// conversion to `AgentConfig`.
#[derive(Debug, Clone, Default, Deserialize)]
struct RawAgentFrontmatter {
    /// Agent name.
    name: Option<String>,
    /// Agent description.
    description: Option<String>,
    /// Tools as a comma-separated string (Claude Code format) or a YAML list.
    tools: Option<StringOrList>,
    /// Model to use.
    model: Option<String>,
    /// Permission mode (camelCase in YAML).
    #[serde(rename = "permissionMode")]
    permission_mode: Option<String>,
    /// Skills as a comma-separated string or a YAML list.
    skills: Option<StringOrList>,
}

/// A frontmatter field written either as `a, b` or as `[a, b]`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
enum StringOrList {
    Comma(String),
    List(Vec<String>),
}

impl StringOrList {
    /// Trimmed, non-empty entries, whichever form was written.
    fn into_items(self) -> Vec<String> {
        match self {
            Self::Comma(s) => parse_comma_list(&s),
            Self::List(items) => items
                .into_iter()
                .map(|item| item.trim().to_string())
                .filter(|item| !item.is_empty())
                .collect(),
        }
    }
}

/// Parse comma-separated string into a vector of trimmed strings.
fn parse_comma_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|item| item.trim().to_string())
        .filter(|item| !item.is_empty())
        .collect()
}

/// Parse agent configuration from markdown content.
///
/// Extracts YAML frontmatter and converts it to `AgentConfig`.
pub fn parse_agent_config(content: &str, fallback_name: &str) -> Result<AgentConfig> {
    parse_agent(content, fallback_name).context("Invalid YAML frontmatter")
}

fn parse_agent(
    content: &str,
    fallback_name: &str,
) -> std::result::Result<AgentConfig, serde_norway::Error> {
    let (yaml_opt, body, _line) = skrills_validate::frontmatter::split_frontmatter(content);

    let raw = if let Some(yaml) = yaml_opt {
        serde_norway::from_str::<RawAgentFrontmatter>(&yaml)?
    } else {
        RawAgentFrontmatter::default()
    };

    let tools = raw.tools.map(StringOrList::into_items);
    let skills = raw.skills.map(StringOrList::into_items);

    // Parse model string into AgentModel enum
    let model = raw.model.map(|m| match m.to_lowercase().as_str() {
        "sonnet" => AgentModel::Sonnet,
        "opus" => AgentModel::Opus,
        "haiku" => AgentModel::Haiku,
        "inherit" => AgentModel::Inherit,
        _ => AgentModel::Other(m),
    });

    Ok(AgentConfig {
        name: raw.name.unwrap_or_else(|| fallback_name.to_string()),
        description: raw.description.unwrap_or_default(),
        tools,
        model,
        permission_mode: raw.permission_mode,
        skills,
        system_prompt: body,
    })
}

/// Information about a duplicate skill that was skipped due to priority.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DuplicateInfo {
    /// The skill name that was duplicated.
    pub name: String,
    /// The source label of the skipped skill.
    pub skipped_source: String,
    /// The root path of the skipped skill.
    pub skipped_root: String,
    /// The source label of the kept skill.
    pub kept_source: String,
    /// The root path of the kept skill.
    pub kept_root: String,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn parse_agent_config_accepts_list_form_tools_and_skills() {
        let content = "---\nname: lister\ntools: [Read, Write, Bash]\nskills:\n  - a:one\n  - b:two\n---\nBody\n";
        let config = parse_agent_config(content, "fallback").unwrap();
        assert_eq!(
            config.tools,
            Some(vec!["Read".into(), "Write".into(), "Bash".into()])
        );
        assert_eq!(config.skills, Some(vec!["a:one".into(), "b:two".into()]));
    }

    #[test]
    fn parse_agent_config_list_form_drops_blank_entries_like_the_string_form() {
        let content = "---\nname: lister\ntools: [\" Read \", \"\"]\n---\nBody\n";
        let config = parse_agent_config(content, "fallback").unwrap();
        assert_eq!(config.tools, Some(vec!["Read".into()]));
    }

    // ============================================================
    // AgentConfig parsing tests
    // ============================================================

    #[test]
    fn test_parse_agent_config_full() {
        let content = r#"---
name: code-reviewer
description: Reviews code for quality and security
tools: Read, Grep, Glob, Bash
model: sonnet
permissionMode: default
skills: review-checklist, security-scan
---

You are an expert code reviewer.

## Guidelines
- Check for security issues
- Ensure code quality
"#;

        let config = parse_agent_config(content, "fallback").unwrap();

        assert_eq!(config.name, "code-reviewer");
        assert_eq!(config.description, "Reviews code for quality and security");
        assert_eq!(
            config.tools,
            Some(vec![
                "Read".to_string(),
                "Grep".to_string(),
                "Glob".to_string(),
                "Bash".to_string()
            ])
        );
        assert_eq!(config.model, Some(AgentModel::Sonnet));
        assert_eq!(config.permission_mode, Some("default".to_string()));
        assert_eq!(
            config.skills,
            Some(vec![
                "review-checklist".to_string(),
                "security-scan".to_string()
            ])
        );
        assert!(config.system_prompt.contains("expert code reviewer"));
        assert!(config.system_prompt.contains("## Guidelines"));
    }

    #[test]
    fn test_parse_agent_config_minimal() {
        let content = r#"---
name: simple-agent
description: A simple agent
---

Simple system prompt."#;

        let config = parse_agent_config(content, "fallback").unwrap();

        assert_eq!(config.name, "simple-agent");
        assert_eq!(config.description, "A simple agent");
        assert!(config.tools.is_none());
        assert!(config.model.is_none());
        assert!(config.permission_mode.is_none());
        assert!(config.skills.is_none());
        assert_eq!(config.system_prompt, "Simple system prompt.");
    }

    #[test]
    fn test_parse_agent_config_no_frontmatter() {
        let content = "# Just Markdown\n\nNo frontmatter here.";

        let config = parse_agent_config(content, "fallback-name").unwrap();

        assert_eq!(config.name, "fallback-name");
        assert_eq!(config.description, "");
        assert!(config.tools.is_none());
        assert!(config.system_prompt.contains("# Just Markdown"));
    }

    #[test]
    fn test_parse_agent_config_empty_tools() {
        let content = r#"---
name: no-tools-agent
description: Agent with no tools
tools: ""
---

Prompt content."#;

        let config = parse_agent_config(content, "fallback").unwrap();

        // Empty string parses to empty vec
        assert_eq!(config.tools, Some(vec![]));
    }

    #[test]
    fn test_parse_agent_config_tools_with_whitespace() {
        let content = r#"---
name: whitespace-test
description: Tests whitespace handling
tools: "  Read  ,  Grep  ,  Glob  "
---

Content."#;

        let config = parse_agent_config(content, "fallback").unwrap();

        assert_eq!(
            config.tools,
            Some(vec![
                "Read".to_string(),
                "Grep".to_string(),
                "Glob".to_string()
            ])
        );
    }

    #[test]
    fn test_parse_agent_config_invalid_yaml() {
        let content = r#"---
name: [invalid yaml
description: missing bracket
---

Content."#;

        let result = parse_agent_config(content, "fallback");
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("Invalid YAML"));
    }

    #[test]
    fn test_parse_agent_config_unclosed_frontmatter() {
        // Unclosed frontmatter should treat everything as body
        let content = r#"---
name: unclosed
description: No closing delimiter

This is the body."#;

        let config = parse_agent_config(content, "fallback-name").unwrap();

        // No closing ---, so no frontmatter parsed
        assert_eq!(config.name, "fallback-name");
        assert!(config.system_prompt.contains("name: unclosed"));
    }

    #[test]
    fn test_parse_agent_config_model_variations() {
        let cases = [
            ("sonnet", AgentModel::Sonnet),
            ("opus", AgentModel::Opus),
            ("haiku", AgentModel::Haiku),
            ("inherit", AgentModel::Inherit),
        ];
        for (model_str, expected) in cases {
            let content = format!(
                r#"---
name: test
description: test
model: {model_str}
---

Content."#
            );

            let config = parse_agent_config(&content, "fallback").unwrap();
            assert_eq!(config.model, Some(expected));
        }
    }

    #[test]
    fn test_parse_agent_config_permission_modes() {
        for mode in ["default", "acceptEdits", "bypassPermissions"] {
            let content = format!(
                r#"---
name: test
description: test
permissionMode: {mode}
---

Content."#
            );

            let config = parse_agent_config(&content, "fallback").unwrap();
            assert_eq!(config.permission_mode, Some(mode.to_string()));
        }
    }

    #[test]
    fn test_parse_comma_list() {
        assert_eq!(parse_comma_list("a, b, c"), vec!["a", "b", "c"]);
        assert_eq!(parse_comma_list("  a  ,  b  "), vec!["a", "b"]);
        assert_eq!(parse_comma_list("single"), vec!["single"]);
        assert!(parse_comma_list("").is_empty());
        assert!(parse_comma_list("  ,  ,  ").is_empty());
    }

    // ============================================================
    // AgentMeta integration tests
    // ============================================================

    #[test]
    fn test_agent_meta_load_config() {
        let tmp = tempdir().unwrap();
        let agent_path = tmp.path().join("agents/test-agent.md");
        fs::create_dir_all(agent_path.parent().unwrap()).unwrap();
        fs::write(
            &agent_path,
            r#"---
name: test-agent
description: Test agent description
tools: Read, Bash
model: sonnet
---

System prompt here."#,
        )
        .unwrap();

        let meta = AgentMeta {
            name: "test-agent".to_string(),
            path: agent_path,
            source: SkillSource::Codex,
            root: tmp.path().to_path_buf(),
            hash: "abc123".to_string(),
        };

        let config = meta.load_config().unwrap();
        assert_eq!(config.name, "test-agent");
        assert_eq!(
            config.tools,
            Some(vec!["Read".to_string(), "Bash".to_string()])
        );
        assert_eq!(config.model, Some(AgentModel::Sonnet));
    }

    #[test]
    fn test_agent_meta_requires_tools_true() {
        let tmp = tempdir().unwrap();
        let agent_path = tmp.path().join("agent.md");
        fs::write(
            &agent_path,
            r#"---
name: tools-agent
description: Has tools
tools: Read, Bash
---

Content."#,
        )
        .unwrap();

        let meta = AgentMeta {
            name: "tools-agent".to_string(),
            path: agent_path,
            source: SkillSource::Codex,
            root: tmp.path().to_path_buf(),
            hash: "abc".to_string(),
        };

        assert!(meta.requires_tools().unwrap());
    }

    #[test]
    fn agent_without_a_tools_key_requires_tools() {
        let tmp = tempdir().unwrap();
        let agent_path = tmp.path().join("agent.md");
        fs::write(
            &agent_path,
            r#"---
name: inherit-agent
description: Inherits tools (no tools field)
---

Content."#,
        )
        .unwrap();

        let meta = AgentMeta {
            name: "inherit-agent".to_string(),
            path: agent_path,
            source: SkillSource::Codex,
            root: tmp.path().to_path_buf(),
            hash: "abc".to_string(),
        };

        // No `tools:` key inherits every tool, so the agent needs tool access.
        assert!(meta.requires_tools().unwrap());
    }

    #[test]
    fn test_agent_meta_requires_tools_false_empty() {
        let tmp = tempdir().unwrap();
        let agent_path = tmp.path().join("agent.md");
        fs::write(
            &agent_path,
            r#"---
name: no-tools-agent
description: Explicitly no tools
tools: ""
---

Content."#,
        )
        .unwrap();

        let meta = AgentMeta {
            name: "no-tools-agent".to_string(),
            path: agent_path,
            source: SkillSource::Codex,
            root: tmp.path().to_path_buf(),
            hash: "abc".to_string(),
        };

        assert!(!meta.requires_tools().unwrap());
    }

    #[test]
    fn test_agent_meta_load_config_file_not_found() {
        let meta = AgentMeta {
            name: "missing".to_string(),
            path: PathBuf::from("/nonexistent/path/agent.md"),
            source: SkillSource::Codex,
            root: PathBuf::from("/nonexistent"),
            hash: "abc".to_string(),
        };

        assert!(meta.load_config().is_err());
    }

    // ============================================================
    // SkillMeta tests
    // ============================================================

    fn make_skill_meta(description: Option<String>) -> SkillMeta {
        SkillMeta {
            name: "test-skill".to_string(),
            path: PathBuf::from("/skills/test.md"),
            source: SkillSource::Claude,
            root: PathBuf::from("/skills"),
            hash: "abc123".to_string(),
            description,
            frontmatter_name: None,
        }
    }

    #[test]
    fn test_has_valid_description_with_content() {
        let meta = make_skill_meta(Some("A helpful skill".to_string()));
        assert!(meta.has_valid_description());
    }

    #[test]
    fn test_has_valid_description_empty_string() {
        let meta = make_skill_meta(Some("".to_string()));
        assert!(!meta.has_valid_description());
    }

    #[test]
    fn test_has_valid_description_whitespace_only() {
        let meta = make_skill_meta(Some("   \t\n  ".to_string()));
        assert!(!meta.has_valid_description());
    }

    #[test]
    fn test_has_valid_description_none() {
        let meta = make_skill_meta(None);
        assert!(!meta.has_valid_description());
    }

    #[test]
    fn test_has_valid_description_with_leading_trailing_whitespace() {
        // Should still be valid if there's actual content
        let meta = make_skill_meta(Some("  valid content  ".to_string()));
        assert!(meta.has_valid_description());
    }

    // ============================================================
    // RuleCategory tests
    // ============================================================

    #[test]
    fn rule_category_as_str_known_variants() {
        assert_eq!(RuleCategory::PreCommit.as_str(), "pre-commit");
        assert_eq!(RuleCategory::PostCommit.as_str(), "post-commit");
        assert_eq!(RuleCategory::PrePush.as_str(), "pre-push");
        assert_eq!(RuleCategory::PromptSubmit.as_str(), "prompt-submit");
        assert_eq!(RuleCategory::Notification.as_str(), "notification");
    }

    #[test]
    fn rule_category_as_str_other() {
        let cat = RuleCategory::Other("custom-hook".to_string());
        assert_eq!(cat.as_str(), "custom-hook");
    }

    #[test]
    fn rule_category_display() {
        assert_eq!(RuleCategory::PreCommit.to_string(), "pre-commit");
        assert_eq!(
            RuleCategory::Other("my-hook".to_string()).to_string(),
            "my-hook"
        );
    }

    #[test]
    fn rule_category_serialization_roundtrip() {
        let categories = vec![
            RuleCategory::PreCommit,
            RuleCategory::PostCommit,
            RuleCategory::PrePush,
            RuleCategory::PromptSubmit,
            RuleCategory::Notification,
            RuleCategory::Other("custom".to_string()),
        ];
        for cat in categories {
            let json = serde_json::to_string(&cat).unwrap();
            let deserialized: RuleCategory = serde_json::from_str(&json).unwrap();
            assert_eq!(cat, deserialized);
        }
    }

    // ============================================================
    // RuleMeta tests
    // ============================================================

    #[test]
    fn rule_meta_serialization_roundtrip() {
        let rule = RuleMeta {
            name: "pre-commit-lint".to_string(),
            path: PathBuf::from("/home/user/.claude/hooks/pre-commit-lint.json"),
            source: "user".to_string(),
            category: RuleCategory::PreCommit,
            enabled: true,
            description: Some("Runs linter before commit".to_string()),
            command: Some("cargo clippy".to_string()),
        };
        let json = serde_json::to_string(&rule).unwrap();
        let deserialized: RuleMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.name, "pre-commit-lint");
        assert_eq!(deserialized.category, RuleCategory::PreCommit);
        assert!(deserialized.enabled);
        assert_eq!(
            deserialized.description,
            Some("Runs linter before commit".to_string())
        );
    }

    #[test]
    fn rule_meta_with_none_fields() {
        let rule = RuleMeta {
            name: "basic".to_string(),
            path: PathBuf::from("/tmp/basic.json"),
            source: "project".to_string(),
            category: RuleCategory::Other("misc".to_string()),
            enabled: false,
            description: None,
            command: None,
        };
        let json = serde_json::to_string(&rule).unwrap();
        let deserialized: RuleMeta = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.name, "basic");
        assert!(!deserialized.enabled);
        assert!(deserialized.description.is_none());
        assert!(deserialized.command.is_none());
    }

    #[test]
    fn extra_source_label_round_trips() {
        assert_eq!(parse_source_key("extra0"), Some(SkillSource::Extra(0)));
        assert_eq!(parse_source_key("extra12"), Some(SkillSource::Extra(12)));
        assert_eq!(
            parse_source_key(&SkillSource::Extra(3).label()),
            Some(SkillSource::Extra(3))
        );
        assert_eq!(parse_source_key("extra"), None);
        assert_eq!(parse_source_key("extrax"), None);
    }

    #[test]
    fn agent_without_a_name_falls_back_to_its_file_stem() {
        let tmp = tempdir().unwrap();
        let agent_path = tmp.path().join("agents/rev.md");
        fs::create_dir_all(agent_path.parent().unwrap()).unwrap();
        fs::write(&agent_path, "---\ndescription: d\n---\nbody").unwrap();
        let meta = AgentMeta {
            name: "agents/rev.md".to_string(),
            path: agent_path,
            source: SkillSource::Claude,
            root: tmp.path().to_path_buf(),
            hash: "h".to_string(),
        };
        assert_eq!(meta.load_config().unwrap().name, "rev");
    }

    #[test]
    fn rule_category_serializes_as_its_manifest_identifier() {
        assert_eq!(
            serde_json::to_string(&RuleCategory::PreCommit).unwrap(),
            "\"pre-commit\""
        );
        assert_eq!(
            serde_json::to_string(&RuleCategory::PromptSubmit).unwrap(),
            "\"prompt-submit\""
        );
        // Data written before the rename still reads.
        let old: RuleCategory = serde_json::from_str("\"precommit\"").unwrap();
        assert_eq!(old, RuleCategory::PreCommit);
    }

    #[test]
    fn agent_load_failure_is_a_discovery_io_error() {
        let meta = AgentMeta {
            name: "missing".to_string(),
            path: PathBuf::from("/nonexistent/path/agent.md"),
            source: SkillSource::Codex,
            root: PathBuf::from("/nonexistent"),
            hash: "abc".to_string(),
        };
        let err = meta.load_config().unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<crate::DiscoveryError>(),
                Some(crate::DiscoveryError::Io { path, .. }) if *path == meta.path
            ),
            "{err:?}"
        );
        assert!(
            err.to_string().contains("/nonexistent/path/agent.md"),
            "{err}"
        );
    }

    #[test]
    fn agent_with_broken_frontmatter_is_an_invalid_yaml_error_naming_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("broken.md");
        std::fs::write(&path, "---\nname: [unclosed\n---\nBody\n").unwrap();
        let meta = AgentMeta {
            name: "broken".to_string(),
            path: path.clone(),
            source: SkillSource::Codex,
            root: dir.path().to_path_buf(),
            hash: String::new(),
        };
        let err = meta.load_config().unwrap_err();
        assert!(
            matches!(
                err.downcast_ref::<crate::DiscoveryError>(),
                Some(crate::DiscoveryError::InvalidYaml { path: at, .. }) if *at == path
            ),
            "{err:?}"
        );
        assert!(err.to_string().contains("broken.md"), "{err}");
    }
}
