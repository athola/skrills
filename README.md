# Skrills

<p align="center">
  <img src="assets/icon.png" alt="Skrills Icon">
</p>

[![Crates.io](https://img.shields.io/crates/v/skrills.svg)](https://crates.io/crates/skrills)
[![Downloads](https://img.shields.io/crates/d/skrills.svg)](https://crates.io/crates/skrills)
[![Docs](https://img.shields.io/github/actions/workflow/status/athola/skrills/book-pages.yml?branch=master&label=docs)](https://athola.github.io/skrills/)
[![CI](https://img.shields.io/github/actions/workflow/status/athola/skrills/ci.yml?branch=master&label=ci)](https://github.com/athola/skrills/actions/workflows/ci.yml)
[![Coverage](https://img.shields.io/github/actions/workflow/status/athola/skrills/coverage.yml?branch=master&label=coverage)](https://github.com/athola/skrills/actions/workflows/coverage.yml)
[![Audit](https://img.shields.io/github/actions/workflow/status/athola/skrills/audit.yml?branch=master&label=audit)](https://github.com/athola/skrills/actions/workflows/audit.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](LICENSE)
[![Mentioned in Awesome Codex CLI](https://awesome.re/mentioned-badge.svg)](https://github.com/RoggeOhta/awesome-codex-cli)

Write a skill once, use it everywhere. Skrills validates and syncs
skills, commands, agents, MCP servers, and hooks across **Claude Code,
Codex CLI, GitHub Copilot CLI, and Cursor**, all from a single Rust binary.

[Install](book/src/installation.md) ·
[User Guide](https://athola.github.io/skrills/) ·
[CLI Reference](book/src/cli.md) ·
[FAQ](book/src/faq.md) ·
[Changelog](book/src/changelog.md)

## Install

**macOS / Linux:**
```bash
curl -LsSf https://raw.githubusercontent.com/athola/skrills/HEAD/scripts/install.sh | sh
```

**Windows PowerShell:**
```powershell
powershell -ExecutionPolicy Bypass -NoLogo -NoProfile -Command "iwr https://raw.githubusercontent.com/athola/skrills/HEAD/scripts/install.ps1 -UseBasicParsing | iex"
```

Or `cargo install skrills`. See the
[installation guide](book/src/installation.md) for HTTP transport and
service setup.

## Everyday use

Skrills handles the loop of writing skills and keeping every CLI
current. The common jobs:

**Make your Claude skills work everywhere.** Codex and Copilot are
strict about frontmatter, and Cursor uses its own rule format. Detect and
fix the incompatibilities, then push to the other CLIs. `validate` and
`analyze` read `~/.claude` only when `SKRILLS_INCLUDE_CLAUDE=1` is set
(or pass `--skill-dir`); `sync-all` always reads it:

```bash
export SKRILLS_INCLUDE_CLAUDE=1
skrills validate --target both --autofix   # fix missing/invalid frontmatter and body
skrills sync-all                            # mirror everything to all four CLIs
```

**Keep two environments in sync.** Edit in one, mirror to another.
The source wins; a sync warns when both sides changed an item since the
last one, `--interactive` lets you keep either side, and
`skrills sync-rollback` undoes a sync
([Conflicts](book/src/cli.md#conflicts)):

```bash
skrills sync-all --from cursor --to claude
```

**Trim context-window cost.** Surface your token-heaviest skills with
reduction suggestions:

```bash
skrills analyze --min-tokens 1000 --suggestions
```

**Watch what's loaded, live.** `cold-window` continuously re-reads your
plugins, skills, commands, and subagents, applying per-source token
attribution and tiered alerts. Render it as a terminal TUI or a browser
dashboard (or both):

```bash
skrills cold-window --tui                    # live TUI in this terminal (q / Ctrl-C to quit)
skrills cold-window --browser --port 8888    # same engine, browser dashboard at /dashboard
skrills cold-window --tui --demo             # invented data that walks every alert tier, as in the GIF
```

To keep the TUI always-on in a [Zellij](https://zellij.dev) pane, see
[Cold-Window: always-on in Zellij](book/src/cold-window.md#always-on-in-zellij).

![Skrills cold-window TUI](assets/gifs/cold-window.gif)

**Let other tools call Skrills.** The MCP server exposes its tools
(validation, sync, intelligence, research, subagents) over stdio or HTTP:

```bash
skrills serve --http 127.0.0.1:3000 --open
```

See the [quickstart tutorial](docs/tutorials/quickstart.md) for a full
walkthrough and the [CLI reference](book/src/cli.md) for every command,
including skill lifecycle tools (`skill-deprecate`, `skill-rollback`,
`skill-import`, `skill-score`, `skill-catalog`).

**Share skills.** Organize skills in a `skills.toml`, on GitHub or in a
folder, and install them by name into any of your tools:

```bash
skrills marketplace add our-org/skills-index
skrills install code-review --target claude,codex
```

Each release is pinned to a commit and a content hash. See
[skill marketplaces](book/src/cli.md#skill-marketplaces).

![Skrills Demo](assets/gifs/quickstart.gif)

## Supported environments

Skrills syncs eight asset types across four CLIs. Each cell reflects
what the adapter reads or writes today:

| Asset | Claude Code | Codex CLI | Copilot CLI | Cursor |
|-------|:-----------:|:---------:|:-----------:|:------:|
| Skills | Y | Y | Y | Y |
| Commands | Y | Y | Y | Y |
| Agents | Y | Y | Y | Y |
| MCP Servers | Y | Y | Y | Y |
| Hooks | Y | -- | -- | Y |
| Instructions / Rules | Y | -- | Y | Y |
| Preferences | Y | Y | Y | -- |
| Plugin Assets | Y | -- | -- | Y |

A dash means that asset doesn't sync to that CLI, either because the CLI
has no equivalent (Codex and Copilot have no hooks) or because the
mapping isn't built yet (Cursor preferences). Copilot gets commands as
`.prompt.md` prompt files. Codex has no agent directory, so agents go one
way, into `~/.agents/skills/agent-<name>`. Cursor already runs the hooks
in `~/.claude/settings.json`, so a Claude-to-Cursor sync skips them
rather than run them twice. Plugin assets flow one way,
from Claude Code to Cursor: the whole plugin tree is mirrored into
Cursor's `plugins/local/`, carrying skill bodies and runtime scripts, and
stale entries are pruned automatically. A sync in the other direction
reports plugin assets as skipped. See the
[sync guide](book/src/sync-guide.md) for details.

A tool not listed here can be a sync source or target too: describe its
layout in one TOML file under `~/.skrills/adapters/`
([Custom Adapters](book/src/custom-adapters.md)).

## CI integration

Validate skills on every pull request with the reusable GitHub Action:

```yaml
- uses: athola/skrills/.github/actions/validate-skills@v0.9.0
  with:
    targets: all
    strict: true
    path: skills/
```

## Configuration

Persistent settings are in `~/.skrills/config.toml` (precedence: CLI
flags > environment variables > config file):

```toml
[serve]
auth_token = "your-secret-token"
tls_auto = true
cors_origins = "https://app.example.com"
allowed_hosts = "skrills.internal:8080"  # needed when binding a non-loopback address
project_roots = ["~/src"]                # project_dir a client may have analyzed
```

See [security docs](docs/security.md) for TLS setup and the
[FAQ](book/src/faq.md) for environment variables.

Without network access, set `SKRILLS_OFFLINE=1` or pass `--offline`:
research and GitHub search serve cached answers, and sync, `validate`
and `analyze` never need the network
([Offline Mode](book/src/runtime-tuning.md#offline-mode)).

## Documentation

| Resource | Description |
|----------|-------------|
| [User Guide](https://athola.github.io/skrills/) | Primary documentation (mdBook) |
| [CLI Reference](book/src/cli.md) | All commands with examples |
| [Sync Guide](book/src/sync-guide.md) | Cross-CLI sync workflows |
| [MCP Tutorial](docs/tutorials/mcp.md) | Server setup and tool reference |
| [Architecture](docs/architecture.md) | Crate graph and runtime flow |
| [Security](docs/security.md) | Auth, TLS, threat model |
| [Changelog](book/src/changelog.md) | Release history |

## Limitations

- Skrills validates and syncs files. It does **not** inject skills into
  prompts at runtime.
- Session-history mining works best with recent Claude Code / Codex CLI
  versions.
- LLM-based skill generation (`create-skill`) runs the `claude` or `codex`
  CLI found on `PATH` (override with `SKRILLS_CLI_BINARY`) and uses that
  CLI's own login. skrills reads no model API key for it. The API-backed
  subagent backends are separate and read `SKRILLS_CLAUDE_API_KEY` or
  `SKRILLS_CODEX_API_KEY`.

## Contributing

```bash
make fmt precommit   # every check the pre-commit hook runs
```

Builds and tests on Rust 1.101 or later. See the
[development guide](book/src/development.md) and
[process guidelines](docs/process-guidelines.md). Update docs and tests
with code. Report bugs with your OS, `skrills --version`, and logs
(`--trace-wire` for MCP). For security, see the
[security policy](docs/security.md).

## License

[MIT](LICENSE)

[![Star History Chart](https://api.star-history.com/svg?repos=athola/skrills&type=date&legend=top-left)](https://www.star-history.com/#athola/skrills&type=date&legend=top-left)
