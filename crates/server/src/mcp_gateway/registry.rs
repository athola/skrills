//! Tool registry for lightweight MCP tool tracking.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// A lightweight entry for an MCP tool (no full schema).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolEntry {
    /// Tool name (e.g., "browser_snapshot").
    pub name: String,
    /// Brief description of what the tool does.
    pub description: String,
    /// Source server/plugin providing this tool.
    pub source: String,
    /// Category for grouping (e.g., "browser", "notion", "sentry").
    pub category: Option<String>,
    /// Estimated token cost if full schema is loaded.
    pub estimated_tokens: usize,
}

/// Registry of available MCP tools with minimal metadata.
#[derive(Debug, Clone, Default)]
pub struct McpToolRegistry {
    /// Tools by name; ordered, so listings are stable.
    tools: BTreeMap<String, McpToolEntry>,
}

impl McpToolRegistry {
    /// Create a new empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a tool entry, replacing any earlier entry with the same name.
    pub fn register(&mut self, entry: McpToolEntry) {
        self.tools.insert(entry.name.clone(), entry);
    }

    /// Get a tool entry by name.
    pub fn get(&self, name: &str) -> Option<&McpToolEntry> {
        self.tools.get(name)
    }

    /// List all tool entries, sorted by name.
    pub fn list_all(&self) -> Vec<&McpToolEntry> {
        self.tools.values().collect()
    }

    /// List tools in a specific category.
    pub fn list_by_category(&self, category: &str) -> Vec<&McpToolEntry> {
        self.tools
            .values()
            .filter(|e| e.category.as_deref() == Some(category))
            .collect()
    }

    /// Get all unique sources, sorted.
    pub fn sources(&self) -> Vec<&str> {
        let sources: BTreeSet<&str> = self.tools.values().map(|e| e.source.as_str()).collect();
        sources.into_iter().collect()
    }

    /// Get all unique categories, sorted.
    pub fn categories(&self) -> Vec<&str> {
        let categories: BTreeSet<&str> = self
            .tools
            .values()
            .filter_map(|e| e.category.as_deref())
            .collect();
        categories.into_iter().collect()
    }

    /// Total number of registered tools.
    pub fn len(&self) -> usize {
        self.tools.len()
    }

    /// Check if registry is empty.
    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_operations() {
        let mut registry = McpToolRegistry::new();

        registry.register(McpToolEntry {
            name: "browser_snapshot".into(),
            description: "Take a browser snapshot".into(),
            source: "playwright".into(),
            estimated_tokens: 150,
            category: Some("browser".into()),
        });

        registry.register(McpToolEntry {
            name: "browser_click".into(),
            description: "Click an element".into(),
            source: "playwright".into(),
            estimated_tokens: 200,
            category: Some("browser".into()),
        });

        registry.register(McpToolEntry {
            name: "notion_search".into(),
            description: "Search Notion".into(),
            source: "notion".into(),
            estimated_tokens: 300,
            category: Some("database".into()),
        });

        assert_eq!(registry.len(), 3);
        assert_eq!(registry.sources(), ["notion", "playwright"]);
        assert_eq!(registry.categories(), ["browser", "database"]);
        assert_eq!(registry.list_by_category("browser").len(), 2);
    }
}
