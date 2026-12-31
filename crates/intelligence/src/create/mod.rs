//! Skill creation via GitHub search or LLM generation.

mod cli_detector;
mod github_search;
mod llm_generator;

pub use cli_detector::{detect_cli_environment, get_cli_binary, CliEnvironment};
pub use github_search::{search_github_skills, GitHubSkillResult};
pub use llm_generator::generate_skill_with_llm;

use serde::{Deserialize, Serialize};

/// Method for creating a new skill.
///
/// Serialized under the same names `Display` prints and `FromStr` reads
/// (`github`, `llm`, `empirical`, `both`); the variant names written before
/// (`GitHubSearch`) still deserialize.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub enum CreationMethod {
    /// Search GitHub for existing skills.
    #[serde(rename = "github", alias = "GitHubSearch")]
    GitHubSearch,
    /// Generate using LLM.
    #[serde(rename = "llm", alias = "LLMGenerate")]
    LLMGenerate,
    /// Generate from empirical session patterns.
    #[serde(rename = "empirical", alias = "Empirical")]
    Empirical,
    /// Default: both GitHub search and LLM in sequence.
    #[default]
    #[serde(rename = "both", alias = "Both")]
    Both,
}

impl std::fmt::Display for CreationMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::GitHubSearch => write!(f, "github"),
            Self::LLMGenerate => write!(f, "llm"),
            Self::Empirical => write!(f, "empirical"),
            Self::Both => write!(f, "both"),
        }
    }
}

impl std::str::FromStr for CreationMethod {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "github" | "search" => Ok(Self::GitHubSearch),
            "llm" | "generate" => Ok(Self::LLMGenerate),
            "empirical" | "pattern" | "patterns" => Ok(Self::Empirical),
            "both" | "all" => Ok(Self::Both),
            _ => Err(format!("Unknown creation method: {}", s)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod creation_method {
        use super::*;

        #[test]
        fn from_str_github_variants() {
            assert_eq!(
                "github".parse::<CreationMethod>().unwrap(),
                CreationMethod::GitHubSearch
            );
            assert_eq!(
                "search".parse::<CreationMethod>().unwrap(),
                CreationMethod::GitHubSearch
            );
            assert_eq!(
                "GITHUB".parse::<CreationMethod>().unwrap(),
                CreationMethod::GitHubSearch
            );
        }

        #[test]
        fn from_str_llm_variants() {
            assert_eq!(
                "llm".parse::<CreationMethod>().unwrap(),
                CreationMethod::LLMGenerate
            );
            assert_eq!(
                "generate".parse::<CreationMethod>().unwrap(),
                CreationMethod::LLMGenerate
            );
            assert_eq!(
                "LLM".parse::<CreationMethod>().unwrap(),
                CreationMethod::LLMGenerate
            );
        }

        #[test]
        fn from_str_empirical_variants() {
            assert_eq!(
                "empirical".parse::<CreationMethod>().unwrap(),
                CreationMethod::Empirical
            );
            assert_eq!(
                "pattern".parse::<CreationMethod>().unwrap(),
                CreationMethod::Empirical
            );
            assert_eq!(
                "patterns".parse::<CreationMethod>().unwrap(),
                CreationMethod::Empirical
            );
        }

        #[test]
        fn from_str_both_variants() {
            assert_eq!(
                "both".parse::<CreationMethod>().unwrap(),
                CreationMethod::Both
            );
            assert_eq!(
                "all".parse::<CreationMethod>().unwrap(),
                CreationMethod::Both
            );
        }

        #[test]
        fn from_str_invalid() {
            let result = "invalid".parse::<CreationMethod>();
            assert!(result.is_err());
            assert_eq!(
                result.unwrap_err(),
                "Unknown creation method: invalid".to_string()
            );
        }
    }

    #[cfg(test)]
    mod creation_method_serde {
        use super::CreationMethod;

        #[test]
        fn creation_method_serde_uses_the_display_names() {
            for (method, name) in [
                (CreationMethod::GitHubSearch, "github"),
                (CreationMethod::LLMGenerate, "llm"),
                (CreationMethod::Empirical, "empirical"),
                (CreationMethod::Both, "both"),
            ] {
                assert_eq!(method.to_string(), name);
                assert_eq!(
                    serde_json::to_string(&method).unwrap(),
                    format!("\"{name}\"")
                );
                let parsed: CreationMethod = serde_json::from_str(&format!("\"{name}\"")).unwrap();
                assert_eq!(parsed, method);
            }
            // Names written before the rename still read.
            let old: CreationMethod = serde_json::from_str("\"GitHubSearch\"").unwrap();
            assert_eq!(old, CreationMethod::GitHubSearch);
        }
    }
}
