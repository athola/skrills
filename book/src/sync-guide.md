# Sync Guide

Skrills synchronizes skills, commands, rules, MCP server configurations, and preferences between Claude Code, Codex CLI, GitHub Copilot CLI, and Cursor IDE. This enables you to maintain a single source of truth while using multiple CLIs.

## Sync Direction

By default, `sync-all` syncs from Claude to **all other CLIs** (Codex, Copilot, and Cursor). No flags required.

```bash
# Claude → ALL other CLIs (simplest form)
skrills sync-all

# Codex → ALL other CLIs
skrills sync-all --from codex

# Claude → Codex only (specific target)
skrills sync-all --to codex

# Claude → Cursor only
skrills sync-all --to cursor

# Cursor → Claude
skrills sync-all --from cursor --to claude
```

## What Gets Synced

### Skills

Skills are copied between skill directories:
- **Claude**: `~/.claude/skills/`
- **Codex**: `~/.agents/skills/{name}/SKILL.md`, the user skills directory Codex loads (frontmatter `name` set to the folder name, `description` required). Skills under the old `~/.codex/skills/` are still read as a source.
- **Copilot**: `~/.copilot/skills/`, or `$COPILOT_HOME/skills/` when `COPILOT_HOME` is set (same SKILL.md format as Codex)
- **Cursor**: `~/.cursor/skills/{name}/SKILL.md` (frontmatter cut to `name` and `description`, which Cursor requires)

Codex skills are disabled by default. Enable them in `~/.codex/config.toml`:

```toml
[features]
skills = true
```

```bash
skrills sync                # Skills only
skrills sync-all            # Everything including skills
```

### Slash Commands

Commands are synced byte-for-byte, preserving non-UTF-8 content:
- **Claude**: `~/.claude/commands/`
- **Codex**: `~/.codex/prompts/`
- **Copilot**: `prompts/{name}.prompt.md` under the Copilot directory (`~/.copilot` by default)
- **Cursor**: `~/.cursor/commands/{name}.md`

```bash
skrills sync-commands --from claude --to codex
skrills sync-commands --from claude --to codex --skip-existing-commands
```

### MCP Server Configurations

MCP server definitions are synchronized between configuration files:
- **Claude Code**: user-scope servers in `~/.claude.json` (not `settings.json`)
- **Codex**: `[mcp_servers.*]` tables in `~/.codex/config.toml`. Codex expands
  no `${VAR}`, so a server with one in `command`, `args`, `env` or `url` is
  skipped and reported; add it by hand, using `env_vars` to forward a variable
- **Copilot**: Uses `mcp-config.json` (separate from main config)
- **Cursor**: Uses `.cursor/mcp.json`

Tool filtering fields (`allowedTools`/`disabledTools`) are preserved during sync. When set, `allowed_tools` restricts which tools are available from a server and `disabled_tools` hides specific tools from the model.

```bash
skrills sync-mcp-servers --from claude --to codex
skrills sync-mcp-servers --from claude --to copilot
skrills sync-mcp-servers --from claude --to cursor
```

### User Preferences

Preferences and settings are synchronized:
- **Copilot**: Uses `config.json` with security field preservation

```bash
skrills sync-preferences --from claude --to codex
skrills sync-preferences --from claude --to copilot
```

### Plugin Assets and Manifest Synthesis

Full-mirror sync copies each plugin's tree into `~/.cursor/plugins/local/<plugin>/`, keeping every file at its path within the plugin so skills resolve companion scripts at the relative paths they document. Claude's `.claude-plugin/` manifest directory is renamed to the `.cursor-plugin/` name Cursor reads, so the plugin registers as installed. Plugin skills travel this path too, so sync leaves them out of the flat `~/.cursor/skills` copy. Skills that belong to no plugin still go there. Unchanged files are skipped by content hash, a path that escapes its plugin directory is refused with a warning, and the executable bit is preserved on Unix. Stale entries under `~/.cursor/plugins/local/` are pruned automatically on each sync.

Each sync mirrors the newest cached version of a plugin (`1.10.0` beats `1.9.21`) over the previous one. The `.skrills-mirror` marker in each mirrored plugin lists the files sync wrote, and only those are ever removed: a file the new version no longer ships goes, while files the plugin creates at runtime stay. A flat `~/.cursor/skills/<name>` copy of a skill the mirror now carries is removed when sync wrote it. Pass `--keep-versions` to keep both; `--dry-run` lists what would be removed. Plugin hook matchers are renamed to Cursor's tool names (`Bash` to `Shell`, `Edit` and `MultiEdit` to `Write`).

Cursor loads the Claude Code plugins enabled in `~/.claude/settings.json` itself when **Include Third-Party Plugins, Skills, and Other Configs** is on, at the version `~/.claude/plugins/installed_plugins.json` records. Sync therefore does not mirror those plugins, or copy their commands and agents, and removes its earlier copies, so Cursor lists each skill once. If you turn that setting off, or your Cursor does not import Claude plugins, set `SKRILLS_CURSOR_COPY_CLAUDE_PLUGINS=1` so sync copies every plugin again.

When a Claude plugin ships without `.claude-plugin/plugin.json` (some upstream plugins, including `typescript-lsp` and `pyright-lsp` from `claude-plugins-official`, ship only a README and source tree), full-mirror sync now synthesizes a minimal manifest instead of dropping the plugin from the target. Synthesis follows a fixed contract:

| Field | Source |
|-------|--------|
| `name` | Plugin directory name in the cache layout |
| `version` | Version segment of the cache path (e.g. `.../typescript-lsp/1.0.0/`) |
| `description` | First non-heading prose line of `README.md`, or `"Plugin '<name>' (manifest synthesized by skrills sync)"` when the first 64 KiB hold no prose or no README exists |
| `commands` / `skills` / `agents` / `hooks` | Empty arrays, matching on-disk reality for plugins that ship no registered components |

Synthesis is gated to **full-mirror sync only** (the default for `--to cursor`). Skill-mirror targets such as Codex, which only consume `skills/` and never read `plugin.json`, leave manifest-less plugins as-is. Real manifests are never overwritten. Synthesis runs only when the plugin walk finds no `plugin.json` on disk.

The manifest holds only keys Claude Code documents; `claude plugin validate` warns about any other. To see which plugins got one, look for `Synthesized .claude-plugin/plugin.json` in the sync log.

No manifest is written, and a warning is logged, when the plugin's directory name holds a quote, a backslash or a control character, or when the name or version is longer than 256 characters. A version that is neither a semantic version nor a commit hash (`HEAD`) is used as it is, with a warning.

## Sync-All Command

The most common workflow is to sync everything at once:

```bash
# Sync from Claude to all other CLIs (no flags needed)
skrills sync-all

# Sync to a specific target only
skrills sync-all --to codex --skip-existing-commands
```

Options:
- `--from`: Source CLI (default: `claude`)
- `--to`: Target CLI (default: all other CLIs)
- `--dry-run`: Preview changes without writing
- `--skip-existing-commands`: Preserve local commands (Claude/Codex only)
- `--validate`: Validate the source skills before anything is written; any error stops the sync
- `--autofix`: Fix the source skills in place first, then validate

To use another CLI as the source of truth, name it with `--from`:

```bash
skrills sync-all --from codex
skrills sync-all --from copilot
skrills sync-all --from cursor
```

`skrills sync-from-claude` is not a shorthand for this: it is an alias of `skrills sync` and copies only skills, from Claude to Codex. The `sync-from-copilot` and `sync-from-cursor` names below are MCP tools, not CLI commands.

## Preview Changes

Before syncing, preview what will change:

```bash
skrills sync-status --from claude
```

This shows:
- Files that would be added
- Files that would be updated
- Configuration differences

## Mirror Command

The `mirror` command syncs files and refreshes Codex's global
`~/.codex/AGENTS.md` (never an `AGENTS.md` in the working directory):

```bash
skrills mirror --skip-existing-commands
```

Use `--dry-run` to preview:

```bash
skrills mirror --dry-run
```

### Cursor Rules

Cursor IDE stores project instructions as `.mdc` files in `.cursor/rules/` with YAML frontmatter controlling when each rule applies. Skrills maps between Cursor rules and Claude/Copilot instruction formats:

| Source | Cursor Rule Mode | Frontmatter |
|--------|-----------------|-------------|
| `CLAUDE.md` or `claude-instructions` | Always-apply | `alwaysApply: true` |
| Source with `globs:` in frontmatter | Auto-attach | Preserve globs, `alwaysApply: false` |
| Other instructions | Agent-requested | `description: "Rule: {name}"`, `alwaysApply: false` |

```bash
# Sync rules from Cursor to Claude
skrills sync-all --from cursor --to claude

# Sync Claude instructions to Cursor rules
skrills sync-all --from claude --to cursor
```

Cursor-only frontmatter fields (`globs`, `alwaysApply`) are preserved in content bytes during Cursor-to-Claude sync but have no effect in Claude. See [ADR 0006](https://github.com/athola/skrills/blob/master/docs/adr/0006-cursor-rules-mapping.md) for the mapping rationale.

### Cursor Hooks

Hook event names are translated between Claude's PascalCase and Cursor's camelCase conventions:

| Claude (PascalCase) | Cursor (camelCase) |
|---------------------|--------------------|
| `PreToolUse` | `preToolUse` |
| `PostToolUse` | `postToolUse` |
| `SessionStart` | `sessionStart` |
| `SessionEnd` | `sessionEnd` |
| `Stop` | `stop` |
| `SubagentStop` | `subagentStop` |
| `UserPromptSubmit` | `beforeSubmitPrompt` |
| `PreCompact` | `preCompact` |

The `Notification` event has no Cursor equivalent and is skipped during sync. See [ADR 0006](https://github.com/athola/skrills/blob/master/docs/adr/0006-cursor-rules-mapping.md) for the full mapping rationale.

Claude-to-Cursor sync does not copy top-level hooks into `~/.cursor/hooks.json`. Cursor loads Claude Code hooks from `~/.claude/settings.json` itself and runs every matching hook from both files, so a copy would run each hook twice. The report lists hooks as skipped for that reason.

A mirrored plugin's `hooks/hooks.json` is rewritten into Cursor's layout: event names become camelCase, each nested `hooks` list is flattened into entries that carry their group's `matcher`, and `${CLAUDE_PLUGIN_ROOT}` becomes the mirror's absolute path. Matchers that are plain tool names are renamed as described under [Plugin Assets](#plugin-assets-and-manifest-synthesis); regular expressions and other names stay as written, so a hook that matches a Claude tool Cursor does not have (such as `Skill`) never fires there.

Cursor-only events (`afterFileEdit`, `beforeShellExecution`) are preserved in raw content during Cursor-to-Claude sync.

### Cursor Agents

Agent fields are translated:
- `background` (Claude) ↔ `is_background` (Cursor)
- `tools` (Claude) has no Cursor equivalent. An agent whose list holds none of `Write`, `Edit`, `MultiEdit`, `NotebookEdit` or `Bash` is written with `readonly: true`, Cursor's only restriction. An agent that keeps a write tool can use every tool in Cursor, and the report names it.

## MCP Tools

When running as an MCP server, these sync tools are available:

| Tool | Description |
|------|-------------|
| `sync-from-claude` | Copy Claude skills to Codex |
| `sync-from-copilot` | Sync Copilot skills and configuration to Claude or Codex |
| `sync-from-cursor` | Sync Cursor skills, rules and configuration to Claude, Codex, or Copilot |
| `sync-to-copilot` | Sync skills and configuration from Claude, Codex, or Cursor to Copilot |
| `sync-to-cursor` | Sync skills, rules and configuration from Claude, Codex, or Copilot to Cursor |
| `sync-skills` | Sync skills with direction option |
| `sync-commands` | Sync slash commands |
| `sync-mcp-servers` | Sync MCP configurations |
| `sync-preferences` | Sync preferences |
| `sync-all` | Sync everything |
| `sync-status` | Preview sync changes |

`sync-commands`, `sync-mcp-servers`, `sync-preferences` and `sync-skills`
write only that category (`sync-skills` to Cursor also mirrors plugins, which
is how plugin skills reach it). A sync tool reports an error result when a
phase fails, and refuses a `dry_run` that is not a boolean.
`sync-from-claude` has no dry run; use `sync-skills` with `dry_run`.

## Environment Variables

- `SKRILLS_MIRROR_SOURCE`: Read skills, commands, agents and the rest from this directory (default `~/.claude`). MCP servers still come from `~/.claude.json`
- `SKRILLS_EXCLUDE_PLUGINS`: Comma-separated plugins that no sync copies, from the command line or through the MCP tools
- `SKRILLS_CURSOR_COPY_CLAUDE_PLUGINS`: `1` or `true` copies every plugin to Cursor, including the ones Cursor loads from Claude Code itself (default off)

## Best Practices

Always preview changes with a dry run before syncing to avoid unexpected overwrites. Sync regularly to keep configurations aligned and prevent drift. After syncing, run `skrills validate` to catch any compatibility issues immediately. To protect your local customizations, use the `--skip-existing-commands` flag. Finally, choose a primary CLI environment and consistently sync from it to maintain a clear source of truth.
