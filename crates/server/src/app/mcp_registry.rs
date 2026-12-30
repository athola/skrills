//! MCP tool registry construction and tool-name categorization.
//!
//! Split out of `app/mod.rs` to keep registry construction separate from lifecycle wiring.
//! Houses the [`build_mcp_registry`] entrypoint that the
//! [`super::SkillService`] constructor calls once at startup, plus
//! the [`ToolCategory`] enum used to tag tool entries by purpose.
//! Both are pure construction-time concerns; isolating them keeps
//! `SkillService::new_with_ttl` focused on lifecycle wiring.

use crate::mcp_gateway::{McpToolEntry, McpToolRegistry};
use crate::tool_schemas;

/// Categorizes tools by their primary purpose.
///
/// Used for organizing and filtering tools by their primary purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolCategory {
    Sync,
    Validation,
    Trace,
    Intelligence,
    Metrics,
    Dependency,
    Research,
    Marketplace,
    Gateway,
}

impl ToolCategory {
    /// Infer category from a tool name using prefix/substring matching.
    pub(crate) fn from_tool_name(name: &str) -> Option<Self> {
        match name {
            // Intelligence tools whose names would otherwise hit the
            // validation prefix rule below.
            "analyze-project-context"
            | "create-skill"
            | "search-skills-github"
            | "search-skills-fuzzy" => Some(Self::Intelligence),
            "list-marketplaces" | "search-marketplace" | "preview-skill" | "install-skill"
            | "outdated-skills" | "publish-skill" => Some(Self::Marketplace),
            n if n.starts_with("sync") => Some(Self::Sync),
            n if n.starts_with("validate") || n.starts_with("analyze") => Some(Self::Validation),
            "skill-diff" => Some(Self::Validation),
            n if n.contains("trace")
                || n.contains("instrument")
                || n.starts_with("skill-loading") =>
            {
                Some(Self::Trace)
            }
            n if n.contains("recommend") || n.contains("suggest") => Some(Self::Intelligence),
            n if n.contains("metric") => Some(Self::Metrics),
            n if n.contains("depend") => Some(Self::Dependency),
            _ => None,
        }
    }

    /// Convert to a string representation for serialization.
    pub(crate) const fn as_str(&self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Validation => "validation",
            Self::Trace => "trace",
            Self::Intelligence => "intelligence",
            Self::Metrics => "metrics",
            Self::Dependency => "dependency",
            Self::Research => "research",
            Self::Marketplace => "marketplace",
            Self::Gateway => "gateway",
        }
    }
}

/// Builds the MCP tool registry from available definitions.
pub(crate) fn build_mcp_registry() -> McpToolRegistry {
    use crate::mcp_gateway::estimate_tokens;

    let mut registry = McpToolRegistry::new();

    // Research tools share no naming pattern, so they are recognised by the
    // group they are declared in.
    let research: Vec<String> = tool_schemas::research_tools()
        .iter()
        .map(|t| t.name.to_string())
        .collect();

    // Register all internal tools from tool_schemas
    for tool in tool_schemas::all_tools() {
        let schema_json = serde_json::to_string(&tool.input_schema).unwrap_or_default();
        let estimated_tokens = estimate_tokens(&schema_json);

        // Infer category from tool name using enum matching
        let category = if research.iter().any(|r| r == tool.name.as_ref()) {
            Some(ToolCategory::Research)
        } else {
            ToolCategory::from_tool_name(&tool.name)
        }
        .map(|c| c.as_str().to_string());

        registry.register(McpToolEntry {
            name: tool.name.to_string(),
            description: tool.description.clone().unwrap_or_default().to_string(),
            source: "skrills".to_string(),
            estimated_tokens,
            category,
        });
    }

    // Register gateway tools themselves (they are categorized explicitly).
    for tool in crate::mcp_gateway::mcp_gateway_tools() {
        let schema_json = serde_json::to_string(&tool.input_schema).unwrap_or_default();
        let estimated_tokens = estimate_tokens(&schema_json);
        registry.register(McpToolEntry {
            name: tool.name.to_string(),
            description: tool.description.clone().unwrap_or_default().to_string(),
            source: "gateway".to_string(),
            estimated_tokens,
            category: Some(ToolCategory::Gateway.as_str().to_string()),
        });
    }

    registry
}

/// Adds the subagent tools `list_tools` advertises, so the gateway lists and
/// counts them like every other tool.
#[cfg(feature = "subagents")]
pub(crate) fn register_subagent_tools(registry: &mut McpToolRegistry, tools: &[rmcp::model::Tool]) {
    use crate::mcp_gateway::estimate_tokens;
    for tool in tools {
        let schema_json = serde_json::to_string(&tool.input_schema).unwrap_or_default();
        registry.register(McpToolEntry {
            name: tool.name.to_string(),
            description: tool.description.clone().unwrap_or_default().to_string(),
            source: "subagents".to_string(),
            estimated_tokens: estimate_tokens(&schema_json),
            category: Some("subagents".to_string()),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::ToolCategory;

    #[test]
    fn intelligence_tools_are_not_filed_under_validation() {
        assert_eq!(
            ToolCategory::from_tool_name("analyze-project-context"),
            Some(ToolCategory::Intelligence)
        );
        assert_eq!(
            ToolCategory::from_tool_name("create-skill"),
            Some(ToolCategory::Intelligence)
        );
        assert_eq!(
            ToolCategory::from_tool_name("analyze-skills"),
            Some(ToolCategory::Validation)
        );
        assert_eq!(
            ToolCategory::from_tool_name("validate-skills"),
            Some(ToolCategory::Validation)
        );
    }

    /// `category=trace` returned two of the four trace tools, and research
    /// tools could not be filtered at all.
    #[test]
    fn every_tool_has_a_category() {
        let registry = super::build_mcp_registry();
        let missing: Vec<&str> = registry
            .list_all()
            .into_iter()
            .filter(|e| e.category.is_none())
            .map(|e| e.name.as_str())
            .collect();
        assert!(missing.is_empty(), "no category: {missing:?}");
        assert_eq!(registry.list_by_category("trace").len(), 4);
        assert_eq!(registry.list_by_category("research").len(), 9);
        assert_eq!(registry.list_by_category("marketplace").len(), 6);
    }

    /// The listing came out in `HashMap` order and changed between runs.
    #[test]
    fn listing_is_sorted_by_name() {
        let registry = super::build_mcp_registry();
        let names: Vec<&str> = registry
            .list_all()
            .iter()
            .map(|e| e.name.as_str())
            .collect();
        let mut sorted = names.clone();
        sorted.sort_unstable();
        assert_eq!(names, sorted);
    }
}
