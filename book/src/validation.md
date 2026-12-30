# Skill Validation

Skrills validates skills for compatibility with Claude Code, Codex CLI, and GitHub Copilot CLI. The three CLIs have different requirements for skill frontmatter, and Skrills checks that your skills work across all environments.

## Validation Targets

### Claude Code (Permissive)

Claude Code accepts any markdown file as a skill. Frontmatter is optional and can contain any fields.

### Codex CLI (Strict)

Codex CLI loads user skills from files named exactly `SKILL.md` under `~/.agents/skills/<name>/`. Skills synced by older skrills versions sit under `~/.codex/skills/`.

Codex CLI also requires YAML frontmatter with specific fields:
- `name`: Required, max 100 characters
- `description`: Required, max 500 characters

Skills without proper frontmatter will fail to load in Codex CLI.

### GitHub Copilot CLI (Strict)

Copilot CLI follows the same validation rules as Codex CLI. Skills must be named `SKILL.md` and placed under `~/.copilot/skills/**/` (`$COPILOT_HOME/skills/**/` when `COPILOT_HOME` is set). The same YAML frontmatter requirements apply:
- `name`: Required, max 100 characters
- `description`: Required, max 500 characters

## Using the Validator

### Basic Validation

Validate all discovered skills against both targets:

```bash
skrills validate
```

Validate for a specific target:

```bash
skrills validate --target codex    # Strict Codex rules
skrills validate --target copilot  # Strict Copilot rules (same as Codex)
skrills validate --target claude   # Permissive Claude rules
skrills validate --target all      # All three targets
skrills validate --target both     # Claude and Codex (default, legacy)
```

### Auto-Fix Missing Frontmatter

The `--autofix` flag automatically adds missing frontmatter by deriving values from the file path and content:

```bash
skrills validate --target codex --autofix
```

For safety, create backups before modifying files:

```bash
skrills validate --target codex --autofix --backup
```

Skills installed by a plugin, and sync's mirror copies, are checked but never
rewritten: the next update or sync would undo the fix. `validate` names them on
stderr. Fix them where they come from.

### Output Formats

Get machine-readable output for CI/CD pipelines:

```bash
skrills validate --format json
```

Show only skills with validation errors:

```bash
skrills validate --errors-only
```

### Validate Specific Directories

Override the default discovery paths:

```bash
skrills validate --skill-dir ~/my-skills --skill-dir ~/other-skills
```

## GitHub Action

The `validate-skills` action validates skills in a pull request and reports
each issue as an annotation on the file:

```yaml
- uses: actions/checkout@v7
- uses: athola/skrills/.github/actions/validate-skills@v0.9.0
  with:
    targets: all
    strict: true
    path: skills/
```

| Input | Default | Meaning |
|-------|---------|---------|
| `targets` | `all` | Comma-separated CLIs: `claude`, `codex`, `copilot`, `both` (Claude and Codex) or `all` |
| `strict` | `true` | Fail the job on an error-level issue; `false` only annotates |
| `path` | `skills/` | Directory that holds the skills |
| `version` | `latest` | The skrills release to install, without the `v` |

The outputs `total`, `errors` and `warnings` hold the counts. The action needs
`jq`, which GitHub-hosted runners have.

A list, such as `targets: codex,copilot`, needs the action itself at a release
after 0.10.0: the `@` part of `uses`, not the `version` input. Earlier ones
take one value.

## MCP Tool

When running as an MCP server (`skrills serve`), the `validate-skills` tool provides the same functionality:

```json
{
  "name": "validate-skills",
  "arguments": {
    "target": "codex",
    "autofix": true
  }
}
```

A skill whose file cannot be read is left out of the counts and listed under
`unreadable` with its `path` and `error`. A skill that could not be auto-fixed
has an `autofix_error` in its entry under `results`.

## Common Validation Issues

Common validation failures often stem from missing YAML frontmatter, specifically the `name` or `description` fields required by Codex. Other issues include names exceeding 100 characters or descriptions longer than 500 characters. You can resolve most of these automatically with the `--autofix` flag, or by manually adding the required fields.

## Best Practices

Write skills with Codex/Copilot requirements in mind. If they pass strict validation, they will work everywhere. Integrate validation into your CI pipeline using `skrills validate --target both --errors-only` to catch issues early. When using `--autofix`, review the changes before committing, especially since generated descriptions might need manual refinement. Finally, run validation after syncing to verify that no incompatible changes were introduced.
