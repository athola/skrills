# Skill Dependency Resolution

The MCP server and the `skrills` CLI treat a relative Markdown link to another skill's `SKILL.md` as a dependency. The `resolve-dependencies` tool, `?resolve=true` and the metrics use this link graph.

Skrills does not read a `depends` list in frontmatter; it keeps the field like any other it does not know. [ADR 0002](adr/0002-skill-dependency-resolution.md) records why the resolver for it was removed.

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

## MCP Resource Reads

Reading `skill://skrills/<source>/<name>?resolve=true` (or `?resolve`) returns the skill's content followed by the content of each transitive dependency from the link graph, one entry per skill. Without the parameter only the skill's own content is returned.
