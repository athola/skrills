# MCP Integration: Using Skrills with Claude Code

This tutorial shows how to use Skrills as an MCP server with Claude Code CLI and other AI coding assistants.

![MCP Demo](../../assets/gifs/mcp.gif)

## Overview

Skrills runs as an MCP (Model Context Protocol) server, providing 42 core tools for skill management and research, plus 9 subagent and 3 gateway tools in a default build:

- **Sync Tools**: Bidirectional sync between Claude, Codex, Copilot, and Cursor
- **Validation Tools**: Validate skills for CLI compatibility
- **Intelligence Tools**: Smart recommendations, project analysis, skill creation
- **Trace Tools**: Skill loading instrumentation and debugging
- **Research Tools**: Academic paper search, knowledge graphs, citations, TRIZ

## Setup

### Option 1: Claude Code Plugin (Recommended)

Installing as a plugin gives you direct access to MCP tools as callable functions (e.g., `mcp__plugin_skrills_skrills__validate-skills`).

**Step 1: Add skrills as a marketplace**

```bash
# From GitHub
claude plugin marketplace add athola/skrills

# Or from local clone
claude plugin marketplace add /path/to/skrills
```

**Step 2: Install the plugin**

```bash
claude plugin install skrills@skrills-marketplace
```

**Step 3: Restart Claude Code** to load the new MCP server.

After installation, tools appear as `mcp__plugin_skrills_skrills__<tool-name>`.

### Option 2: MCP Server (User-Level)

Register it at user scope, which Claude Code records in `~/.claude.json`:

```bash
claude mcp add --scope user skrills -- skrills serve
```

`skrills setup --client claude` runs this for you.

### Option 3: MCP Server (Project-Level)

Add to `.mcp.json` in your project root:

```json
{
  "mcpServers": {
    "skrills": {
      "type": "stdio",
      "command": "skrills",
      "args": ["serve"]
    }
  }
}
```

### For Codex

Add to `~/.codex/config.toml` (or run `skrills setup --client codex`):

```toml
[mcp_servers.skrills]
type = "stdio"
command = "skrills"
args = ["serve"]
```

## Using Skrills Tools

### Method 1: Direct Tool Calls (Plugin Installation)

When installed as a plugin, tools are directly callable functions:

```
# Tools appear as mcp__plugin_skrills_skrills__<tool-name>
mcp__plugin_skrills_skrills__validate-skills
mcp__plugin_skrills_skrills__sync-all
mcp__plugin_skrills_skrills__skill-metrics
```

This provides the same experience as Notion, Sentry, and other plugin MCP servers.

### Method 2: CLI Commands

The most reliable way to use skrills functionality is via CLI commands. Many MCP tools have a corresponding CLI command:

| MCP Tool | CLI Command | Example |
|----------|-------------|---------|
| `search-skills-fuzzy` | `skrills search-skills` | `skrills search-skills databas` |
| `validate-skills` | `skrills validate` | `skrills validate --target all` |
| `analyze-skills` | `skrills analyze` | `skrills analyze --min-tokens 500` |
| `skill-metrics` | `skrills metrics` | `skrills metrics` |
| `recommend-skills-smart` | `skrills recommend-skills-smart` | `skrills recommend-skills-smart` |
| `suggest-new-skills` | `skrills suggest-new-skills` | `skrills suggest-new-skills` |
| `sync-all` | `skrills sync-all` | `skrills sync-all --to codex` |
| `create-skill` | `skrills create-skill` | `skrills create-skill myskill --description "..."` |
| `list-marketplaces` | `skrills marketplace list` | `skrills marketplace list` |
| `search-marketplace` | `skrills search-marketplace` | `skrills search-marketplace "code review"` |
| `preview-skill` | `skrills install --dry-run` | `skrills install code-review --dry-run` |
| `install-skill` | `skrills install` | `skrills install code-review --target claude,codex` |
| `outdated-skills` | `skrills outdated` | `skrills outdated` |
| `publish-skill` | `skrills publish` | `skrills publish ./my-skill --marketplace ./skills-index` |

**Example: Validate skills for all CLIs**
```bash
skrills validate --target all --autofix
```

**Example: Get skill metrics**
```bash
skrills metrics --format json
```

**Example: Sync to Copilot**
```bash
skrills sync-all --to copilot --dry-run
```

### Method 3: Natural Language Prompts

When working in Claude Code, ask the model to use skrills tools with natural language:

```
# In an interactive Claude Code session:
"Use the skrills MCP server to search for skills related to testing"
"Ask skrills to recommend skills for this project"
"Use skrills to validate my skills for Codex compatibility"
```

### Method 4: MCP Resources

Skills are exposed as MCP resources. Use the built-in tools to access them:

```
# List skrills resources
Use ListMcpResourcesTool with server="skrills"

# Read a specific skill
Use ReadMcpResourceTool with server="skrills" and uri="skill://skrills/claude/my-skill"
```

## Available MCP Tools (42 Total)

Run `skrills serve --list-tools` to see all available tools.

All tools accept both kebab-case (`search-papers`) and snake_case
(`search_papers`) names for cross-client compatibility.

### Sync Tools (11)

| Tool | Description |
|------|-------------|
| `sync-from-claude` | Copy skills from ~/.claude to ~/.agents/skills, where Codex loads them |
| `sync-from-copilot` | Sync from GitHub Copilot CLI |
| `sync-from-cursor` | Sync from Cursor IDE |
| `sync-to-copilot` | Sync to GitHub Copilot CLI |
| `sync-to-cursor` | Sync to Cursor IDE |
| `sync-skills` | Sync SKILL.md files between agents |
| `sync-commands` | Sync slash commands |
| `sync-mcp-servers` | Sync MCP server configurations |
| `sync-preferences` | Sync preferences |
| `sync-all` | Sync everything |
| `sync-status` | Preview sync changes (dry run) |

### Validation Tools (3)

| Tool | Description |
|------|-------------|
| `validate-skills` | Validate for Claude/Codex/Copilot compatibility |
| `analyze-skills` | Analyze token usage and optimization |
| `search-skills-fuzzy` | Typo-tolerant skill search |

### Intelligence Tools (6)

| Tool | Description |
|------|-------------|
| `recommend-skills` | Dependency-based recommendations |
| `recommend-skills-smart` | AI-powered recommendations |
| `analyze-project-context` | Analyze project languages/frameworks |
| `suggest-new-skills` | Identify gaps in skill library |
| `create-skill` | Create skill via GitHub/LLM |
| `search-skills-github` | Search GitHub for skills |

### Marketplace Tools (6)

Add a marketplace first with `skrills marketplace add`; no tool can.
To have your client ask before `install-skill` and `publish-skill`, see
[Marketplace Tools](../../book/src/cli.md#marketplace-tools).

| Tool | Description |
|------|-------------|
| `list-marketplaces` | List the marketplaces you added |
| `search-marketplace` | Search them for skills |
| `preview-skill` | Show a skill's files and hash without installing |
| `install-skill` | Install or update what was previewed |
| `outdated-skills` | Check installed skills against their marketplaces |
| `publish-skill` | Add a release to a marketplace on your machine |

### Trace Tools (4)

| Tool | Description |
|------|-------------|
| `skill-loading-status` | Check skill roots and instrumentation |
| `enable-skill-trace` | Install trace/probe skills |
| `disable-skill-trace` | Remove trace skills |
| `skill-loading-selftest` | Confirm skills are loading |

### Research Tools (9)

| Tool | Description |
|------|-------------|
| `search-papers` | Search arXiv, Semantic Scholar, and OpenAlex |
| `search-discussions` | Search Hacker News via Algolia |
| `resolve-doi` | Resolve DOI metadata via CrossRef and Unpaywall |
| `fetch-pdf` | Download and cache a paper's PDF |
| `query-knowledge-graph` | Query nodes, edges, and stats |
| `add-knowledge-node` | Add a node (topic, paper, implementation, discussion) |
| `link-knowledge` | Create a typed edge between two nodes |
| `track-citations` | Track, query forward/backward citations |
| `resolve-contradiction` | TRIZ contradiction matrix lookup |

### Other Tools (3)

| Tool | Description |
|------|-------------|
| `resolve-dependencies` | Get transitive dependencies/dependents |
| `skill-metrics` | Aggregate skill statistics |
| `get-context-stats` | MCP gateway context statistics |

## Verifying MCP Connection

### Check Server Status

```bash
# Verify skrills is in PATH
which skrills

# List available MCP tools
skrills serve --list-tools

# Run diagnostics
skrills doctor
```

### In Claude Code

Use `/mcp` to see connected servers. You should see:
```
Reconnected to skrills.
```

## Troubleshooting

### MCP Server Not Connecting

1. **Check PATH**: Ensure `skrills` is in your PATH
   ```bash
   which skrills
   ```

2. **Verify configuration**: Check your MCP settings
   ```bash
   jq '.mcpServers.skrills' ~/.claude.json
   # or for project-level:
   cat .mcp.json | jq '.mcpServers.skrills'
   ```

3. **Run diagnostics**:
   ```bash
   skrills doctor
   ```

4. **Restart Claude Code** to reload MCP configuration

### Tools Not Working

If MCP tools don't respond:

1. **Use CLI instead**: Most MCP tools have CLI equivalents
   ```bash
   skrills validate --target codex
   skrills metrics
   ```

2. **Check server logs**: Enable debug mode
   ```bash
   RUST_LOG=debug skrills serve
   ```

3. **Test server directly**: Verify tools are advertised
   ```bash
   skrills serve --list-tools
   ```

## Tips

- **CLI is most reliable**: Use `skrills <command>` for guaranteed functionality
- **Natural language works**: Ask Claude to "use skrills to..." for MCP access
- **Check connection**: Use `/mcp` in Claude Code to verify connection
- **JSON output**: Add `--format json` to CLI commands for machine parsing
- **Dry run first**: Use `--dry-run` before sync operations

## Requirements

- Skrills installed and in PATH
- Claude Code CLI (for Claude integration)
- Codex CLI (for Codex integration, optional)
- GitHub Copilot CLI (for Copilot integration, optional)
