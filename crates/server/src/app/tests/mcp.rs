//! MCP tests - MCP registry and tool operations

use super::super::*;

#[test]
fn test_mcp_registry_is_populated_on_service_creation() {
    // Build MCP registry and verify it has tools registered
    let registry = build_mcp_registry();

    // Should have at least the 22 internal tools + 3 gateway tools
    assert!(
        registry.len() >= 25,
        "Expected at least 25 tools, got {}",
        registry.len()
    );

    // Verify source categories exist
    let sources = registry.sources();
    assert!(
        sources.contains(&"skrills"),
        "Registry should have skrills tools"
    );
    assert!(
        sources.contains(&"gateway"),
        "Registry should have gateway tools"
    );

    // Verify we can look up specific tools
    assert!(
        registry.get("sync-skills").is_some(),
        "Should find sync-skills tool"
    );
    assert!(
        registry.get("list-mcp-tools").is_some(),
        "Should find list-mcp-tools gateway tool"
    );

    // Verify token estimates are reasonable
    let total_tokens = registry
        .list_all()
        .iter()
        .map(|e| e.estimated_tokens)
        .sum::<usize>();
    assert!(
        total_tokens > 100 && total_tokens < 100_000,
        "Total tokens {} should be in reasonable range",
        total_tokens
    );
}
