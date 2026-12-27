# Skill Dependency Resolution

Two mechanisms exist, and they do not share data:

- **Links**: the MCP server and the `skrills` CLI treat a relative Markdown link to another skill's `SKILL.md` as a dependency. The `resolve-dependencies` tool, `?resolve=true` and the metrics use this graph.
- **`depends` frontmatter**: `skrills-validate` parses it and the resolver in `skrills-analyze` resolves it, with cycle detection, semver constraints, source pinning and optional dependencies. This is a library API. No CLI command or MCP tool calls it yet, so a `depends` entry has no effect on them.

## Frontmatter Schema

```yaml
---
name: my-skill
description: Does something useful
version: 1.2.0  # Skill's own version
depends:
  - base-skill                           # Simple: any version, any source
  - name: utility-skill                  # Structured: explicit name
    version: "^2.0"                      # Semver constraint
    source: codex                        # Source pinning
    optional: true                       # Optional dependency
  - codex:auth-helpers@^1.0              # Compact: source:name@version
---
```

### Dependency Formats

| Format | Example | Use Case |
|--------|---------|----------|
| Simple | `base-skill` | Any version, any source |
| Compact | `codex:auth@^1.0` | Pinned source and version |
| Structured | `{ name, version, source, optional }` | Full control |

## Resolution Algorithm (Library)

The `skrills-analyze` resolver performs a depth-first traversal with cycle detection:

1. **Cycle detection**: Tracks in-progress nodes and errors if a node is revisited.
2. **Version matching**: Validates semver constraints against skill versions.
3. **Optional handling**: Skips missing optionals with a warning (or errors if `strict_optional` is set).
4. **Topological order**: Returns dependencies before dependents.

```
resolve(skill, registry, options) -> Result<ResolutionResult>:
    visited = Set()
    in_stack = Set()  # For cycle detection
    resolved = []
    warnings = []

    fn visit(skill_name, depth, required_by):
        if skill_name in in_stack:
            return Err(CircularDependency)
        if skill_name in visited:
            return Ok(())  # Already resolved
        if depth > options.max_depth:
            return Err(MaxDepthExceeded)

        in_stack.add(skill_name)
        skill = registry.lookup(skill_name)

        if skill is None:
            if is_optional:
                warnings.push("Skipped optional: {skill_name}")
                return Ok(())
            return Err(NotFound)

        # Check version constraint
        if version_req and skill.version:
            if !version_req.matches(skill.version):
                return Err(VersionMismatch)

        # Recursively resolve dependencies
        for dep in skill.depends:
            visit(dep.name, depth + 1, skill_name)?

        in_stack.remove(skill_name)
        visited.add(skill_name)
        resolved.push(skill)  # Post-order = deps before dependents

    visit(skill, 0, "root")
    return ResolutionResult { resolved, warnings }
```

## MCP Tool: `resolve-dependencies`

Walks the link graph from one skill.

| Argument | Type | Default | Meaning |
|----------|------|---------|---------|
| `uri` | string | required | Skill URI, such as `skill://skrills/codex/my-skill/SKILL.md` |
| `direction` | string | `dependencies` | `dependencies` (what this skill links to) or `dependents` (what links to it) |
| `transitive` | boolean | `true` | Follow links beyond the first level |

**Structured result:**
```json
{
  "uri": "skill://skrills/codex/my-skill/SKILL.md",
  "direction": "dependencies",
  "transitive": true,
  "results": [
    "skill://skrills/codex/utility/SKILL.md",
    "skill://skrills/codex/base-skill/SKILL.md"
  ],
  "count": 2
}
```

Results are breadth-first, nearest first. The skill itself is never listed, even when links form a cycle. A link to a file that is not a discovered skill is left out.

## Validation

`validate-skills` reports dependency problems when `check_dependencies` is `true`. Each entry has a `type` and a `target`; problems with a local file also have a `line`:

| Type | Meaning |
|------|---------|
| `missing_module`, `missing_reference`, `missing_script`, `missing_asset`, `missing_file` | The skill links to a local file that does not exist |
| `unresolved_skill` | A dependency is not among the discovered skills |

It does not check `depends` entries.

## Implementation Details

### Data Structures

#### Frontmatter Schema (`crates/validate/src/frontmatter.rs`)

```rust
/// A declared skill dependency.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(untagged)]
pub enum DeclaredDependency {
    /// Simple string form: "skill-name" or "source:skill-name@version"
    Simple(String),
    /// Structured form with explicit fields
    Structured {
        name: String,
        #[serde(default)]
        version: Option<String>,
        #[serde(default)]
        source: Option<String>,
        #[serde(default)]
        optional: bool,
    },
}

/// Normalized dependency after parsing.
#[derive(Debug, Clone, PartialEq)]
pub struct NormalizedDependency {
    pub name: String,
    pub version_req: Option<semver::VersionReq>,
    pub source: Option<String>,
    pub optional: bool,
}

/// Extended frontmatter with dependency support.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SkillFrontmatter {
    pub name: Option<String>,
    pub description: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub depends: Vec<DeclaredDependency>,
    #[serde(flatten)]
    pub extra: HashMap<String, serde_norway::Value>,
}
```

#### Resolution API (`crates/analyze/src/resolve/`)

```rust
/// Resolution options.
#[derive(Debug, Clone)]
pub struct ResolveOptions {
    /// If true, treat missing optional deps as errors.
    pub strict_optional: bool,
    /// Maximum recursion depth (default: 50).
    pub max_depth: usize,
    /// If true, skip version checking.
    pub ignore_versions: bool,
}

/// A resolved dependency with metadata.
#[derive(Debug, Clone, Serialize)]
pub struct ResolvedDependency {
    pub uri: String,
    pub name: String,
    pub source: SkillSource,
    pub version: Option<String>,
    pub optional: bool,
    pub depth: usize,
}

/// Resolution result.
#[derive(Debug, Clone, Serialize)]
pub struct ResolutionResult {
    /// Resolved dependencies in topological order (deps first).
    pub resolved: Vec<ResolvedDependency>,
    /// Warnings (e.g., skipped optional deps).
    pub warnings: Vec<String>,
}

/// Errors during resolution.
#[derive(Debug, Clone, thiserror::Error)]
pub enum ResolveError {
    #[error("Circular dependency detected: {chain}")]
    CircularDependency { chain: String },
    #[error("Dependency not found: '{name}' (required by '{required_by}')")]
    NotFound { name: String, required_by: String },
    #[error("Version mismatch for '{name}': requires {required} but found {found}")]
    VersionMismatch { name: String, required: String, found: String },
    #[error("Maximum resolution depth ({0}) exceeded")]
    MaxDepthExceeded(usize),
    #[error("Failed to parse dependencies for '{skill}': {message}")]
    ParseError { skill: String, message: String },
    #[error("Skill '{0}' not found in dependency graph")]
    SkillNotInGraph(String),
}
```

### MCP Resource Reads

Reading `skill://skrills/<source>/<name>?resolve=true` (or `?resolve`) returns the skill's content followed by the content of each transitive dependency from the link graph, one entry per skill. Without the parameter only the skill's own content is returned.
