---
description: Sync skills and instructions from Claude, Codex, or Cursor to GitHub Copilot CLI.
argument-hint: "[--from claude|codex|cursor] [--dry-run]"
triggers: copilot sync, github copilot, export to copilot, copilot instructions
---

# Sync to Copilot

Sync to GitHub Copilot CLI using the skrills MCP server.

Use the `mcp__plugin_skrills_skrills__sync-to-copilot` tool with:
- `from`: Source agent (claude, codex, or cursor). Default: claude
- `dry_run`: Preview changes without writing

Parse `$ARGUMENTS` for:
- `--from <agent>` or `-f <agent>`: Source agent (default: claude)
- `--dry-run` or `-n`: Preview mode

This writes to the Copilot directory: `COPILOT_HOME` when set, else an existing `$XDG_CONFIG_HOME/copilot`, else `~/.copilot`:
- Skills → `skills/{name}/SKILL.md`
- Commands → `prompts/{name}.prompt.md`
- Agents → `agents/`
- Instructions → `instructions/`
- MCP servers → `mcp-config.json`
- Preferences → `config.json`

Report:
- Skills synced successfully
- Any format conversions applied
- Files created/updated in Copilot directory

Handle errors:
- If Copilot directory doesn't exist: Offer to create it
- If source invalid: List valid options (claude, codex, cursor)
- If write permission denied: Report path and suggest fix
