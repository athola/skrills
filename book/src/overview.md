# What is Skrills?

Skrills validates, analyzes, and synchronizes skills across Claude Code, Codex CLI, GitHub Copilot CLI, and Cursor. It resolves compatibility issues between the four environments and provides tools to manage context usage effectively.

## The Problem

Claude Code, Codex CLI, GitHub Copilot CLI, and Cursor all use markdown-based "skills," but they enforce different requirements. Claude Code has a permissive structure, Codex CLI and Copilot CLI demand strict YAML frontmatter, and Cursor uses `.mdc` rule files with mode-specific fields like `globs` and `alwaysApply`. Skills written for one tool often fail in the others.

Skrills solves this friction by validating frontmatter and schema compliance, syncing configurations and skills between all four CLIs, and analyzing token usage to prevent context overflow.

## Core Features

### Validate Skills
The validation engine checks compliance with Codex's strict requirements. You can automatically fix missing frontmatter by running:

```bash
skrills validate --target codex --autofix
```

### Analyze Token Usage
To prevent context window exhaustion, Skrills identifies heavy skills that might need optimization:

```bash
skrills analyze --min-tokens 1000 --suggestions
```

### Sync Between Tools
Skrills mirrors your configuration between environments, verifying your tools are available everywhere:

```bash
skrills sync-all                  # Claude to every other CLI
skrills sync-all --from cursor    # Cursor as source of truth
skrills sync                      # Skills only, Claude to Codex
```

### Run as MCP Server
You can expose these capabilities directly to your AI assistant by running Skrills as an MCP server, or launch the browser dashboard:

```bash
skrills serve                               # MCP server over stdio
skrills serve --http 127.0.0.1:3000 --open  # Browser dashboard with REST API
```

### HTML Portal
Skrills can generate a self-contained HTML portal on demand via the `html-portal-generator` skill. The generated `skrills-portal.html` provides an interactive browser-based interface for exploring skills, validating content, analyzing tokens, converting between CLI formats, and browsing the full MCP tool and CLI command reference. The portal works offline on `file://` protocol and can be uploaded into AI application portals. The file is git-ignored, so regenerate it per release rather than committing snapshots.

## Quick Start

1. **Install:**
   ```bash
   curl -LsSf https://raw.githubusercontent.com/athola/skrills/HEAD/scripts/install.sh | sh
   ```

2. **Validate:**
   ```bash
   skrills validate
   ```

3. **Sync:**
   ```bash
   skrills sync-from-claude
   ```

## Key Concepts

### Skills
Skills are `SKILL.md` files containing instructions and metadata. By default Skrills scans `~/.codex/skills`, `~/.copilot/skills` (and `$COPILOT_HOME/skills` when set), `~/.cursor/skills` and the shared `~/.agents/skills` directory that Codex, Cursor and Copilot CLI load. `SKRILLS_INCLUDE_CLAUDE=1` adds `~/.claude/skills` and the Claude Code plugin cache. Cursor rules under `~/.cursor/rules/` are not scanned by default.

### MCP (Model Context Protocol)
Skrills implements the Model Context Protocol, allowing assistants to invoke its tools (validation, analysis, sync) directly during a session.

### Validation Targets
Validation rules depend on the target. Claude Code is permissive and accepts any markdown with optional frontmatter. Codex CLI and Copilot CLI are strict, requiring `name` and `description` fields in the YAML frontmatter. There is no Cursor target: Cursor loads `SKILL.md` files, and `.mdc` rules are not validated.

## Architecture

Skrills is a Rust workspace of 15 crates. The `cli` crate builds the
`skrills` binary; `server` holds the MCP server and the engine the
subcommands call. The
[architecture overview](https://github.com/athola/skrills/blob/master/docs/architecture.md)
lists every crate and its purpose.

## Next Steps

- [Installation Guide](installation.md)
- [Sync Guide](sync-guide.md)
- [MCP Token Optimization](mcp-token-optimization.md)
- [FAQ](faq.md)
