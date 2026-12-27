use crate::scanner::{default_priority, discover_agents, discover_skills, RootSettings};
use crate::types::{AgentMeta, SkillMeta, SkillRoot, SkillSource};
use anyhow::{anyhow, Result};
use pathdiff::diff_paths;
use skrills_state::{env_include_claude, env_include_marketplace, extra_dirs_from_env, home_dir};
use std::fs;
use std::path::{Path, PathBuf};

/// Command template used to launch an agent specification: the command
/// `skrills agent` runs, with `{}` for the agent file path. Built by
/// `skrills_subagents::launch`; a test keeps the two equal.
pub const DEFAULT_AGENT_RUN_TEMPLATE: &str = r#"codex exec --sandbox workspace-write "Load the agent spec file at the path \"{}\" and execute its instructions""#;
/// Determines the skill root directories based on configuration and environment.
pub fn skill_roots_from_env(extra_dirs: &[PathBuf]) -> Result<Vec<SkillRoot>> {
    Ok(crate::scanner::skill_roots(
        &home_dir()?,
        &RootSettings::from_env()?,
        extra_dirs,
    ))
}

/// Merges extra directories from environment variables and CLI arguments.
pub fn merge_extra_dirs(cli_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = extra_dirs_from_env();
    dirs.extend(cli_dirs.iter().cloned());
    dirs
}

/// Determines the agent root directories based on configuration and environment.
pub fn agent_roots(extra_dirs: &[PathBuf]) -> Result<Vec<SkillRoot>> {
    let home = home_dir()?;
    let mut roots = Vec::new();
    // Prefer mirrored agents first, then Claude/cache/marketplace agents.
    let order = default_priority();
    let include_claude = env_include_claude();
    for source in order {
        let root = match source {
            SkillSource::Codex => home.join(".codex/agents"),
            SkillSource::Claude => {
                if !include_claude {
                    continue;
                }
                home.join(".claude/agents")
            }
            SkillSource::Marketplace => {
                if !include_claude || !env_include_marketplace() {
                    continue;
                }
                home.join(".claude/plugins/marketplaces")
            }
            SkillSource::Cache => {
                if !include_claude {
                    continue;
                }
                home.join(".claude/plugins/cache")
            }
            SkillSource::Mirror => home.join(".codex/skills-mirror"), // skills mirror may include agents; keep for completeness
            SkillSource::Agent => home.join(".agent/agents"),
            SkillSource::Extra(_) => continue,
            _ => continue, // Handle future variants
        };
        roots.push(SkillRoot { root, source });
    }
    for (idx, dir) in extra_dirs.iter().enumerate() {
        roots.push(SkillRoot {
            root: dir.clone(),
            source: SkillSource::Extra(idx as u32),
        });
    }
    Ok(roots)
}

/// Collects skills from configured directories.
pub fn collect_skills(extra_dirs: &[PathBuf]) -> Result<Vec<SkillMeta>> {
    discover_skills(&skill_roots_from_env(extra_dirs)?, None)
}

/// Collects agents from configured directories.
pub fn collect_agents(extra_dirs: &[PathBuf]) -> Result<Vec<AgentMeta>> {
    discover_agents(&agent_roots(extra_dirs)?)
}

/// Reads the content of a skill file.
pub fn read_skill(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(text),
        Err(_) => {
            // Fallback to lossily decoding non-UTF-8 skill files so we can
            // still serve and mirror multilingual/binary skills without
            // crashing.
            let bytes = fs::read(path)?;
            Ok(String::from_utf8_lossy(&bytes).to_string())
        }
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let haystack = haystack.as_bytes();
    let needle = needle.as_bytes();
    if needle.len() > haystack.len() {
        return false;
    }
    for i in 0..=(haystack.len() - needle.len()) {
        let mut ok = true;
        for j in 0..needle.len() {
            if !haystack[i + j].eq_ignore_ascii_case(&needle[j]) {
                ok = false;
                break;
            }
        }
        if ok {
            return true;
        }
    }
    false
}

/// Resolves a skill specification to its canonical name.
///
/// A unique case-insensitive exact match wins outright; otherwise the spec is
/// matched as a substring and must select exactly one skill.
pub fn resolve_skill<'a>(spec: &str, skills: &'a [SkillMeta]) -> Result<&'a str> {
    let mut exact: Vec<&str> = skills
        .iter()
        .map(|s| s.name.as_str())
        .filter(|name| name.eq_ignore_ascii_case(spec))
        .collect();
    exact.sort_unstable();
    exact.dedup();
    if let [only] = exact.as_slice() {
        return Ok(only);
    }
    let mut matches: Vec<&str> = skills
        .iter()
        .map(|s| s.name.as_str())
        .filter(|name| name.eq_ignore_ascii_case(spec) || contains_ignore_ascii_case(name, spec))
        .collect();
    matches.sort_unstable();
    matches.dedup();
    match matches.len() {
        0 => Err(anyhow::anyhow!("skill not found for spec: {spec}")),
        1 => Ok(matches[0]),
        _ => Err(anyhow::anyhow!(
            "spec '{spec}' is ambiguous (matches: {})",
            matches.join(", ")
        )),
    }
}

/// Resolves an agent specification to its canonical metadata.
///
/// A unique case-insensitive exact match wins outright; otherwise the spec is
/// matched as a substring and must select exactly one agent.
pub fn resolve_agent<'a>(spec: &str, agents: &'a [AgentMeta]) -> Result<&'a AgentMeta> {
    let mut exact: Vec<&AgentMeta> = agents
        .iter()
        .filter(|a| a.name.eq_ignore_ascii_case(spec))
        .collect();
    exact.sort_by(|a, b| a.name.cmp(&b.name));
    exact.dedup_by(|a, b| a.name == b.name);
    if let [only] = exact.as_slice() {
        return Ok(only);
    }
    let mut matches: Vec<&AgentMeta> = agents
        .iter()
        .filter(|a| a.name.eq_ignore_ascii_case(spec) || contains_ignore_ascii_case(&a.name, spec))
        .collect();
    matches.sort_by(|a, b| a.name.cmp(&b.name));
    matches.dedup_by(|a, b| a.name == b.name);
    match matches.len() {
        0 => Err(anyhow!("agent not found for spec: {spec}")),
        1 => Ok(matches[0]),
        _ => Err(anyhow!(
            "spec '{spec}' is ambiguous (matches: {})",
            matches
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// Reads a prefix of a file's content, appending "…" if truncated.
pub fn read_prefix(path: &Path, max: usize) -> Result<String> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    // One byte past `max` tells a file of exactly `max` bytes from a longer one.
    let mut buf = Vec::with_capacity(max.saturating_add(1));
    file.by_ref()
        .take((max as u64).saturating_add(1))
        .read_to_end(&mut buf)?;
    let truncated = buf.len() > max;
    if truncated {
        buf.truncate(max);
        // Drop a character the cut split rather than show U+FFFD.
        if let Err(e) = std::str::from_utf8(&buf) {
            if e.error_len().is_none() {
                buf.truncate(e.valid_up_to());
            }
        }
    }
    let mut s = String::from_utf8_lossy(&buf).into_owned();
    if truncated {
        s.push('…');
    }
    Ok(s)
}

/// Calculates the relative path from one path to another.
pub fn relative_path(from: &Path, to: &Path) -> Option<PathBuf> {
    diff_paths(to, from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn env_guard() -> std::sync::MutexGuard<'static, ()> {
        skrills_test_utils::env_guard()
    }

    #[test]
    fn resolve_agent_prefers_unique_match_and_flags_ambiguity() {
        let agents = vec![
            AgentMeta {
                name: "alpha/agent.md".into(),
                path: PathBuf::from("alpha/agent.md"),
                source: SkillSource::Codex,
                root: PathBuf::from("/root"),
                hash: "a".into(),
            },
            AgentMeta {
                name: "beta/agent.md".into(),
                path: PathBuf::from("beta/agent.md"),
                source: SkillSource::Claude,
                root: PathBuf::from("/root"),
                hash: "b".into(),
            },
        ];

        let resolved = resolve_agent("alpha", &agents).unwrap();
        assert_eq!(resolved.name, "alpha/agent.md");

        let err = resolve_agent("agent", &agents).unwrap_err();
        assert!(err.to_string().contains("ambiguous"));
    }

    fn skill(name: &str) -> SkillMeta {
        SkillMeta {
            name: name.to_string(),
            path: PathBuf::from("/tmp/SKILL.md"),
            source: SkillSource::Codex,
            root: PathBuf::from("/tmp"),
            hash: "x".to_string(),
            description: None,
            frontmatter_name: None,
        }
    }

    fn agent(name: &str) -> AgentMeta {
        AgentMeta {
            name: name.to_string(),
            path: PathBuf::from("/tmp/agent.md"),
            source: SkillSource::Codex,
            root: PathBuf::from("/tmp"),
            hash: "x".to_string(),
        }
    }

    /// `foo` used to be reported ambiguous whenever `foobar` existed, so it
    /// could never be selected at all.
    #[test]
    fn resolve_skill_prefers_an_exact_match_over_substring_matches() {
        let skills = vec![skill("foo"), skill("foobar")];

        assert_eq!(resolve_skill("foo", &skills).unwrap(), "foo");
        assert_eq!(resolve_skill("FOO", &skills).unwrap(), "foo");
        assert!(resolve_skill("fo", &skills)
            .unwrap_err()
            .to_string()
            .contains("ambiguous"));
    }

    #[test]
    fn resolve_agent_prefers_an_exact_match_over_substring_matches() {
        let agents = vec![agent("foo"), agent("foobar")];

        assert_eq!(resolve_agent("foo", &agents).unwrap().name, "foo");
        assert!(resolve_agent("fo", &agents)
            .unwrap_err()
            .to_string()
            .contains("ambiguous"));
    }

    #[test]
    fn test_priority_labels() {
        let labels = crate::priority_labels();
        assert_eq!(
            labels,
            vec![
                "codex",
                "mirror",
                "claude",
                "copilot",
                "cursor",
                "marketplace",
                "cache",
                "agent"
            ]
        );
    }

    #[test]
    fn skill_roots_excludes_claude_when_env_disabled() {
        let _guard = env_guard();
        let _include = skrills_test_utils::set_env_var("SKRILLS_INCLUDE_CLAUDE", Some("0"));
        let roots = skill_roots_from_env(&[]).unwrap();
        let labels: Vec<_> = roots.iter().map(|r| r.source.label()).collect();
        assert!(
            !labels.contains(&"claude".to_string())
                && !labels.contains(&"marketplace".to_string())
                && !labels.contains(&"cache".to_string()),
            "Claude-derived roots should be excluded when SKRILLS_INCLUDE_CLAUDE=0"
        );
    }

    /// `/api/skills` serves Copilot skills from both paths; MCP resources
    /// must see the same roots.
    #[test]
    fn skill_roots_include_both_copilot_paths() {
        let _guard = env_guard();
        let temp = tempfile::tempdir().unwrap();
        let _home = skrills_test_utils::set_env_var("HOME", temp.path().to_str());
        let roots = skill_roots_from_env(&[]).unwrap();
        let copilot: Vec<_> = roots
            .iter()
            .filter(|r| r.source == SkillSource::Copilot)
            .map(|r| r.root.clone())
            .collect();
        assert!(
            copilot.contains(&temp.path().join(".copilot/skills")),
            "{copilot:?}"
        );
        if let Some(config) = dirs::config_dir() {
            assert!(
                copilot.contains(&config.join("copilot/skills")),
                "{copilot:?}"
            );
        }
    }

    /// Cursor loads skills from `~/.cursor/skills`, where sync writes them;
    /// MCP discovery must list that root too.
    #[test]
    fn skill_roots_include_the_cursor_skills_dir() {
        let _guard = env_guard();
        let temp = tempfile::tempdir().unwrap();
        let _home = skrills_test_utils::set_env_var("HOME", temp.path().to_str());
        let roots = skill_roots_from_env(&[]).unwrap();
        assert!(
            roots
                .iter()
                .any(|r| r.source == SkillSource::Cursor
                    && r.root == temp.path().join(".cursor/skills")),
            "{roots:?}"
        );
    }

    /// A file of exactly `max` bytes is complete, and a cut must not split a
    /// UTF-8 character into U+FFFD.
    #[test]
    fn read_prefix_marks_only_real_truncation_on_a_char_boundary() {
        let temp = tempdir().unwrap();
        let exact = temp.path().join("exact.md");
        fs::write(&exact, "abcd").unwrap();
        assert_eq!(read_prefix(&exact, 4).unwrap(), "abcd");

        let long = temp.path().join("long.md");
        fs::write(&long, "abcé more").unwrap(); // é is two bytes at 3..5
        assert_eq!(read_prefix(&long, 4).unwrap(), "abc…");
        assert_eq!(read_prefix(&long, 5).unwrap(), "abcé…");
    }

    #[test]
    fn test_priority_labels_and_rank_map() {
        let (labels, rank_map) = crate::priority_labels_and_rank_map();

        assert_eq!(labels.len(), 8);
        assert_eq!(rank_map.len(), 8);

        assert_eq!(rank_map.get("codex").unwrap(), 1);
        assert_eq!(rank_map.get("mirror").unwrap(), 2);
        assert_eq!(rank_map.get("claude").unwrap(), 3);
        assert_eq!(rank_map.get("copilot").unwrap(), 4);
        assert_eq!(rank_map.get("cursor").unwrap(), 5);
        assert_eq!(rank_map.get("marketplace").unwrap(), 6);
        assert_eq!(rank_map.get("cache").unwrap(), 7);
        assert_eq!(rank_map.get("agent").unwrap(), 8);
    }

    #[test]
    fn resolve_skill_is_case_insensitive_and_supports_substring_match() {
        let skills = vec![
            SkillMeta {
                name: "FooBar".to_string(),
                path: PathBuf::from("/tmp/SKILL.md"),
                source: SkillSource::Codex,
                root: PathBuf::from("/tmp"),
                hash: "x".to_string(),
                description: None,
                frontmatter_name: None,
            },
            SkillMeta {
                name: "Baz".to_string(),
                path: PathBuf::from("/tmp/SKILL.md"),
                source: SkillSource::Codex,
                root: PathBuf::from("/tmp"),
                hash: "y".to_string(),
                description: None,
                frontmatter_name: None,
            },
        ];

        assert_eq!(resolve_skill("foobar", &skills).unwrap(), "FooBar");
        assert_eq!(resolve_skill("BAR", &skills).unwrap(), "FooBar");
    }

    #[test]
    fn resolve_agent_is_case_insensitive_and_supports_substring_match() {
        let agents = vec![
            AgentMeta {
                name: "AlphaBeta".to_string(),
                path: PathBuf::from("/tmp/agent.md"),
                source: SkillSource::Codex,
                root: PathBuf::from("/tmp"),
                hash: "x".to_string(),
            },
            AgentMeta {
                name: "Gamma".to_string(),
                path: PathBuf::from("/tmp/agent.md"),
                source: SkillSource::Codex,
                root: PathBuf::from("/tmp"),
                hash: "y".to_string(),
            },
        ];

        assert_eq!(
            resolve_agent("alphabeta", &agents).unwrap().name,
            "AlphaBeta"
        );
        assert_eq!(resolve_agent("BETA", &agents).unwrap().name, "AlphaBeta");
    }
}
