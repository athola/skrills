---
description: Copy skills from Claude Code (~/.claude) into Codex.
argument-hint: "[--include-marketplace]"
triggers: claude import, import from claude, claude to codex, claude migration
---

# Sync from Claude

Copy Claude Code skills to Codex using the skrills MCP server.

Use the `mcp__plugin_skrills_skrills__sync-from-claude` tool with:
- `include_marketplace`: Include marketplace skills (default: false)

Parse `$ARGUMENTS` for:
- `--include-marketplace`: Include marketplace skills

The tool writes as soon as it is called and has no dry run. For a preview, or
for Cursor or Copilot as the target, use the `sync-skills` tool with `to` and
`dry_run` instead.

This reads skills from `~/.claude/` and writes them to `~/.agents/skills/`,
where Codex loads user skills from.

Report:
- Number of skills copied
- Number of skills skipped
- Any warnings

Handle errors:
- If Claude directory doesn't exist: Report and exit cleanly
