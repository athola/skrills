//! Tests for the app module.
//!
//! This module contains tests organized into logical submodules:
//!
//! - `config` - Skill root selection, project directory resolution
//! - `validation` - Skill validation, autofix, dependency checking
//! - `dependency` - Dependency graph, transitive resolution
//! - `resource` - Resource reading with dependency resolution
//! - `search` - Fuzzy skill search
//! - `trace` - Skill loading status, trace instrumentation
//! - `intelligence` - Smart recommendations, skill creation, GitHub search
//! - `mcp` - MCP registry contents
//! - `research` - Knowledge graph, citation tracking, TRIZ resolution

mod config;
mod dependency;
mod intelligence;
mod mcp;
mod offline;
mod research;
mod resource;
mod search;
mod trace;
mod validation;

use super::SkillService;
use crate::test_support::TempHome;
use skrills_discovery::{SkillRoot, SkillSource};
use std::time::Duration;

/// The arguments of a tool call, from a JSON object.
fn args(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    value.as_object().cloned().unwrap()
}

/// A service without extra roots, in an empty home. Bind the home first, as
/// returned, so that it outlives the service.
fn service_in_temp_home() -> (TempHome, SkillService) {
    let home = TempHome::new();
    let service = SkillService::new_with_ttl(Vec::new(), Duration::from_secs(1)).unwrap();
    (home, service)
}

/// A service over one extra root that holds these `(directory, SKILL.md)`
/// skills.
fn service_with_skills(
    skills: &[(impl AsRef<str>, impl AsRef<str>)],
) -> (tempfile::TempDir, SkillService) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("skills");
    for (name, body) in skills {
        let dir = root.join(name.as_ref());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), body.as_ref()).unwrap();
    }
    let roots = vec![SkillRoot {
        root,
        source: SkillSource::Extra(0),
    }];
    let service = SkillService::new_with_roots_for_test(roots, Duration::from_secs(60)).unwrap();
    service.invalidate_cache().unwrap();
    (temp, service)
}
