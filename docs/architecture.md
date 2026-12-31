# Architecture

The `skrills` crate (`crates/cli`) parses the command line and dispatches to focused handlers that call subsystems for discovery, synchronization, and runtime management. Those handlers drive the `SkillService` in `skrills-server`, which exposes resources and tools over MCP.

## Runtime Flow

```mermaid
graph TD
    CLI[CLI parser] --> App[dispatcher::run]
    App --> Commands[commands/* handlers]
    Commands --> SkillService
    SkillService --> Discovery[discovery & validation]
    SkillService --> State[manifest & cache TTL]
    App --> Sync[sync and mirror]
    App --> Setup[setup]
    App --> Tui[tui flow]
    App --> Doctor[doctor diagnostics]
```

## Crate Dependency Graph

Edges are the `[dependencies]` in each `crates/*/Cargo.toml`. Dashed edges are
optional (feature-gated). `test-utils` is a dev-dependency only and is left out.

```mermaid
graph TD
    cli[cli<br/>clap, commands, dispatcher] --> server[server<br/>MCP runtime, engine]
    cli --> sync & validate & analyze & intelligence & setup
    cli --> tome & discovery & state & snapshot & subagents
    cli -. optional .-> dashboard[dashboard<br/>terminal UI]
    server --> sync[sync]
    server --> setup[setup<br/>install and MCP registration]
    server --> validate[validate]
    server --> analyze[analyze]
    server --> intelligence[intelligence]
    server --> discovery[discovery]
    server --> metrics[metrics<br/>SQLite telemetry]
    server --> tome[tome<br/>research APIs, caching]
    server --> state & snapshot
    server -. optional .-> subagents[subagents]
    cli & server --> marketplace[marketplace<br/>skill index, install, publish]
    marketplace --> intelligence & state & sync & validate
    dashboard --> metrics & discovery & sync & snapshot
    analyze --> snapshot
    analyze -. optional .-> intelligence
    sync --> validate & discovery & snapshot
    setup --> sync
    discovery --> validate & state
    subagents --> discovery & state
    intelligence --> snapshot & subagents
    tome --> snapshot

    subgraph leaf["Leaf Crates (no internal deps)"]
        validate
        state[state]
        metrics
        snapshot[snapshot]
    end
```

## Crate Responsibilities

| Crate | Purpose |
|-------|---------|
| `cli` | The `skrills` binary and library: clap definitions, subcommand handlers, dispatcher, `~/.skrills/config.toml` loading, sync TUI, doctor, cold-window CLI |
| `server` | MCP server and the engine subcommands call: `SkillService`, tool schemas, HTTP transport, REST API (`/api/mcp-servers`), Leptos SSR browser dashboard |
| `sync` | Bidirectional Claude/Codex/Copilot/Cursor sync, the AGENTS.md skill/agent references, the Claude to Codex agent copy |
| `setup` | `skrills setup`: binary install, MCP registration and uninstall per client; the server reads it to report whether setup ran |
| `marketplace` | Skill marketplaces: the TOML skill index, install and publish |
| `validate` | Skill validation (Claude/Codex/Copilot targets; Cursor has none) |
| `analyze` | Token counting, dependencies |
| `intelligence` | Recommendations, project analysis, skill generation |
| `discovery` | Skill/agent discovery, ranking, env-driven root lists and name resolution |
| `state` | Environment config, persistence |
| `subagents` | Multi-backend agent runtime |
| `dashboard` | Terminal skill dashboard (ratatui) |
| `metrics` | SQLite store for skill loads, invocations, validations, sync |
| `tome` | Research API orchestration, knowledge graph, citation tracking, caching |
| `snapshot` | Cold-window wire-format types shared by the analyzer, the TUI and the browser SSE handler |
| `test-utils` | Shared test infrastructure (fixtures, RAII guards, temp dirs) |

## Design Principles

Leaf crates (`validate`, `state`, `metrics` and `snapshot`) have no internal dependencies, and `discovery` depends only on `validate` and `state`, which keeps the graph acyclic. `AgentAdapter` allows pluggable adapters for Claude, Codex, Copilot, and Cursor, while `SyncOrchestrator<S, T>` uses compile-time dispatch for type safety. The `subagents` feature turns on the server's subagent tools only: `cli` and `intelligence` always link the `subagents` crate.

## Module Organization

The `app` module is split to stay under the 2500 LOC threshold (ADR-0001):

| Module | Purpose |
|--------|---------|
| `mod.rs` | Core SkillService, MCP handlers, resource serving |
| `tools.rs` | Sync, validation, skill-diff, and skill-trace tool implementations |
| `intelligence.rs` | Intelligence tool implementations |
| `marketplace.rs` | Skill marketplace tools, over the `skrills-marketplace` crate |
| `research.rs` | Research API tool handlers (tome crate integration) |
| `mcp_registry.rs` | MCP tool registry construction and tool-name categorization |
| `skill_metrics.rs` | Aggregate metrics shared by the `skill-metrics` tool and `skrills metrics` |
| `skill_recommendations.rs` | Recommendation ranking shared by `recommend-skills` and `skrills recommend` |

`wc -l crates/server/src/app/*.rs` gives current sizes.

**LOC Monitoring**: When any `app` module approaches 2000 lines, extract the next logical group (e.g., subagent tool handlers or resource-serving methods). `tools.rs` is the closest today.

## Roadmap

Command handlers are in `crates/cli/src/commands/`, one submodule per command group, so CLI commands line up with MCP tools. `crates/cli` uses `skrills-server` to start the MCP and HTTP servers (`app`, `http_transport`, `tls_auto`, `trace`, `tool_schemas`, `mcp_gateway`, `api`) and, for now, to run `SkillService` offline in `recommend`, `metrics`, `resolve` and the intelligence commands; ADR 0009 records what moved out and what is left. Future work includes consolidating `sync-from-claude` with `sync-all`. The `app` module size is monitored to trigger refactoring at the threshold.

## Related Documents

- [ADR 0001: Pivot to Support Engine](adr/0001-pivot-to-support-engine.md)
- [ADR 0002: Skill Dependency Resolution](adr/0002-skill-dependency-resolution.md)
- [ADR 0003: CLI Parity for Intelligence Tools](adr/0003-cli-parity-intelligence-tools.md)
- [ADR 0004: Intelligence Crate Versioning](adr/0004-intelligence-crate-versioning.md)
- [ADR 0007: Cold-Window Architecture](adr/0007-cold-window-architecture.md)
- [ADR 0008: Plugin-Asset Mirroring and the Shared Skills Directory](adr/0008-plugin-asset-mirroring-and-shared-skills-dir.md)
- [ADR 0009: One Sync Engine and Server Crate Boundaries](adr/0009-one-sync-engine-and-crate-boundaries.md)
- [ADR 0010: Token Analysis Without the Intelligence Crate](adr/0010-analyze-independent-of-intelligence.md)
- [ADR 0011: Skill Marketplaces](adr/0011-community-skill-registry.md)
- [Book: Overview](../book/src/overview.md)
