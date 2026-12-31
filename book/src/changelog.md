# Changelog Highlights

## Unreleased

- **Skill marketplaces**: a `skills.toml` organizes skills in categories and pins each release to a commit and a content hash. `marketplace add` takes one from GitHub or a folder; `search-marketplace`, `install`, `outdated` and `publish` work with it, for any tool with an adapter. `install` shows the files and asks. The same work is there as MCP tools. See [Skill marketplaces](cli.md#skill-marketplaces).
- **Skill usage in the dashboard**: `serve --http` imports skill loads from Claude Code and Codex transcripts and shows loads and sessions per skill and CLI. The page is redesigned, fits a phone, and suggests skills to clean up. See [CLI Reference](cli.md).
- **Removed**: `sync-pull`, three always-empty `/api/metrics/rules` routes and the `forward` and `backward` actions of `track-citations`, none of which did anything. The analytics cache no longer stores prompt text. Back up `~/.codex/subagents/runs.json` before going back to 0.10 or earlier.

## 0.10.0 (2026-12-04)

- **Rollback**: `sync-all`, `mirror`, `sync-agents`, `prune --apply` and the MCP sync tools snapshot what they overwrite or delete, and `skrills sync-rollback` restores the latest snapshot (`--list` shows them).
- **Prune**: `skrills prune --suggest` lists skills that session history shows unused; `--apply` deletes them inside a snapshot, and refuses when the history is shorter than the threshold unless `--ignore-short-history` is given. Plugin, marketplace and mirror skills are never deleted.
- **Custom adapters**: one TOML file in `~/.skrills/adapters/` makes another tool a `--from`/`--to` value for the sync commands. See [Custom Adapters](custom-adapters.md).
- **Offline mode**: `SKRILLS_OFFLINE=1` or `--offline` makes the research and GitHub search tools serve cached answers, and refuses LLM skill generation and the subagent HTTP backends. Without it, a connectivity probe decides, skipped when a proxy is set. See [Offline Mode](runtime-tuning.md#offline-mode).
- **Exit status**: `sync-all` and `mirror` exit non-zero when a sync phase fails, and print the phase's warnings.

- **Older sync output**: a skill sync to Cursor removes the folder v0.8.2 or v0.9.0 wrote under the full skill path (`synced<id>docs` beside `docs`), and an agent sync to Codex removes the `~/.codex/skills/agent-<name>` copy those releases left, which Cursor still loads. A dry run names them, `--keep-versions` keeps them, and `sync-rollback` restores them. Agent and skill descriptions that are not valid YAML or exceed 1,024 characters are rewritten so Cursor and Codex load them, with `<example>` blocks cut first; the original rides along in the copy, so a sync back to Claude restores it.
- **Action needed**: a skill written without the `description` Cursor or Codex needs is listed last, under `Action needed`, with its source file and the fix, instead of among the conversion warnings; dry runs list it too. `WriteReport` gains an `action_needed` field, which breaks struct literals outside this workspace.
- **Cursor plugin duplicates**: Cursor loads the Claude Code plugins enabled in `~/.claude/settings.json` on its own, so the `~/.cursor/plugins/local` mirror of them made Cursor list each of their skills twice. Sync no longer mirrors a plugin Cursor imports and removes its earlier mirror of one (only a directory carrying the mirror marker, only the files its ledger lists); a dry run names it, `--keep-versions` keeps it, and `sync-rollback` restores it. Its commands and agents are no longer copied into `~/.cursor/commands` and `~/.cursor/agents` either (that copy also turned a plugin command's `modules/*.md` into top-level commands); an earlier copy is removed only while it still holds what sync wrote, so a file edited or put there by hand stays. Cursor then loads the version `installed_plugins.json` records, and plugins recorded at an older version than the plugin cache holds are listed under `Action needed` with the `claude plugin update` that fixes it. A plugin also installed from Cursor's own marketplace, skills an older mirror left without recording them, and a skill in `~/.cursor/skills` sync did not write that shares its name with a plugin skill, are listed under `Action needed`, since only you can remove them. For a Cursor that does not import Claude plugins, `SKRILLS_CURSOR_COPY_CLAUDE_PLUGINS=1` copies every plugin as before.
- **Cursor hooks after a prune**: when sync prunes a plugin mirror that carried hooks, `Action needed` asks to restart open Cursor windows and agent sessions. They keep the hooks they loaded at start, and each one fails with `can't open file` once its script is gone.
- **Plugin cache**: a git checkout Claude Code leaves in `~/.claude/plugins/cache` while installing (`temp_git_<id>`) is no longer read as a marketplace. Its `skills`, `docs` and `tests` folders had become Cursor plugins; the next Cursor sync prunes them.
- **Build**: building from source needs Rust 1.91 (was 1.89), for `notify` 9; `rusqlite` 0.43 and `axum-server` 0.9.

## 0.9.1 (2026-10-30)

- **Cursor**: skills synced to Cursor keep the `name` and `description` frontmatter Cursor needs to load them. A mirrored plugin's `hooks/hooks.json` is rewritten to Cursor's hook layout. Top-level Claude hooks are no longer copied, because Cursor already loads them from `~/.claude/settings.json`. Agents with no write tool become `readonly`.
- **Codex**: skills go to `~/.agents/skills`, the only user skills directory Codex documents, instead of `~/.codex/skills`. This covers `sync`, `mirror`, `sync-all`, the TUI, the `sync-from-claude` and `sync-all` MCP tools, and `create-skill` for a Codex-only install. Discovery and `skrills setup --universal` use `~/.agents/skills` in place of `~/.agent/skills`, which no tool loads. `sync-from-claude` now reports `warnings` instead of the `synced` name list.
- **Copilot**: on macOS, sync and `skrills setup` write to `~/.copilot` (or `COPILOT_HOME`), where Copilot CLI reads, instead of `~/Library/Application Support/copilot`.
- **Claude MCP servers**: sync reads and writes them in `~/.claude.json`, where Claude Code loads user servers, instead of `~/.claude/settings.json`. Servers an earlier version wrote into `settings.json` are no longer read.

- **Codex agents**: go to `~/.agents/skills/agent-<name>`. A Claude model is no longer replaced by `gpt-4o` on Codex or Copilot; the target keeps its own model.
- **Sync safety**: the Cursor plugin mirror no longer deletes or overwrites a plugin it skipped or a directory it does not own, one unwritable item no longer stops a whole phase, and concurrent syncs into one target wait on a lock file.
- **Server**: credentials in MCP server arguments and hook commands are redacted from the dashboard API, `cold-window --browser` checks `Host`, `fetch-pdf` refuses private addresses, an empty auth token is refused, and the dashboard works with `--auth-token` (open it at `/#token=<TOKEN>`).
- **CLI**: `skrills doctor` exits non-zero when it finds problems. `--include-description`, `--include-quality` and `--suggestions` turn off with `=false`. `cold-window --alert-budget` must be at least 3.
- **Validation**: autofix keeps every frontmatter field, writes YAML that parses, and no longer panics on long descriptions with multibyte characters.
- **API**: `SyncError` has a new `KillSwitchEngaged` variant, which breaks exhaustive matches outside this workspace.
- **Codex agents run sandboxed**: `skrills agent` and `multi-cli-agent` run `codex exec --sandbox workspace-write`; `--dangerously-bypass-sandbox` restores the old unsandboxed run.
- **Kill switch across processes**: while cold-window's kill switch is engaged, syncs in every other process refuse to write.
- **Skill roots**: CLI commands, the dashboard and `/api/skills` scan `~/.claude` only with `SKRILLS_INCLUDE_CLAUDE=1`, as the MCP server does.
- **Sync**: each skill gets one folder name in every target, skrills-written skill folders carry a `.skrills-synced` marker, JSON config rewrites keep key order, and marketplace skills sync when `--include-marketplace` is given.
- **TUIs**: `Esc` backs out of what is open, then quits, in both TUIs; cold-window master-ack holds until the alert resolves.
- **Build**: MSRV 1.89, YAML via `serde_norway`, tests run in parallel, and every shell script follows one style checked by `scripts/shellcheck.sh` (shellcheck plus shfmt).
- **API**: `skrills_sync::Platform` replaces platform strings, and skrills-server drops its deprecated items. Both break callers outside this workspace.
- **Agent timeout**: `skrills agent` and `multi-cli-agent` stop a run after `--timeout` seconds (default 1800, `0` for no limit).
- **Setup**: `skrills setup --universal --include-marketplace` also copies marketplace skills; off by default.
- **Crates**: skrills-server no longer exports `discovery`, `sync`, `setup` or `config`. They moved to `skrills-discovery`, `skrills_sync`, the new `skrills-setup` crate and the CLI (ADR 0009).

## 0.9.0 (2026-10-13)

- **Security**: `Host` is validated on every HTTP route, not only `/mcp`. `setup --universal` syncs skill directories only, instead of copying all of `~/.claude` (credentials and transcripts included) into `~/.agent`. `serve --http` reads `auth_token` from the config file itself, subagent CLI children no longer inherit server secrets, and skill generation sends the GitHub token only to GitHub. `fetch-pdf`, the tome clients and MCP `create-skill` are bounded. Third-party GitHub Actions are pinned to commit SHAs, and rustls, h2, quinn-proto and crossbeam-epoch advisories are closed.
- **BREAKING: `cold-window` shows only real data unless `--demo` is passed**. `--alert-budget` must be at least 2, and a ceiling at or below 50K scales the Advisory and Caution tiers to 20% and 50% of it. See [Cold-Window Real-Time Analysis](cold-window.md).
- **BREAKING: Commands fail loudly**: `validate` exits non-zero on errors, `serve --http --watch` and `skill-catalog --category` are refused, `cert renew` refuses a CA-issued certificate without `--force`, and tracing goes to stderr so `--format json` stdout stays parseable.
- **Fix: `sync-all --validate` and `--autofix` work**: the source skills are validated for the strictest target before any target is written, and any error aborts every target. See [CLI Reference](cli.md#sync-all).
- **Change: Copilot prompt files are written as `.prompt.md`** (`.prompts.md` is still read). Sync writes are atomic, keep a `.skrills-bak` of user config files, merge MCP servers by name, and write CLAUDE.md inside a marked block.
- **Migration: rmcp 1.8 to 3.4**, with the advertised MCP protocol capped at 2025-11-25. The CLI moved from `skrills-server` into the `skrills` crate.
- **Fix**: setup, uninstall and `doctor` agree on where each client is registered (Codex in `~/.codex/config.toml`). Subagent CLI runs honour timeouts and `stop-run` kills the child. The dashboard reads the shared `~/.skrills/metrics.db`. Cursor plugin sync mirrors the whole plugin tree, not only its manifest.

## 0.8.2 (2026-05-30)

- **BREAKING: `Esc` no longer quits the cold-window TUI**: it closes the topmost overlay, then clears zoom, and does nothing at the base surface (lazygit/gitui/k9s convention). Quit with `q` or `Ctrl-C`. See [Cold-Window Real-Time Analysis](cold-window.md).
- **Feature: Cold-Window TUI surface (`skrills cold-window --tui`)**: The cold-window panes now mount in a crossterm raw-mode loop, completing the surface the v0.8.0 panes were built for. `--tui` renders alerts, ranked hints, the research panel, and the token/budget status bar live in the current terminal, subscribing to the same engine bus as the browser surface; both can run together. Quit with `q` or `Ctrl-C`; `--no-bell` silences the WARNING-tier bell. First paint is asserted under the spec § 6 SC3 500ms budget (`cold_window_tui_startup_under_five_hundred_ms`, previously `#[ignore]`d for the missing launch path). See [`Cold-Window Real-Time Analysis`](cold-window.md).
- **Feature: Responsive `--tui` layout**: The panes re-flow live on resize across three width tiers: wide (≥ 80 cols) keeps the 60/40 two-column layout, medium (60-79 cols) slims the research column so alert/hint text stays readable, and narrow (< 60 cols) stacks every pane full-width with a collapsed research pane as a three-line badge. The status bar stays pinned to the bottom in every tier. Layout is a pure `plan_layout` function tested without a terminal. Also fixes `ResearchPaneState::default` to start collapsed (matching `new()`) instead of silently opening the pane on launch.

## 0.8.1 (2026-05-09)

- **Fix: Synthesize `plugin.json` for manifest-less plugins**: Plugins shipped without `.claude-plugin/plugin.json` (e.g. `typescript-lsp`, `pyright-lsp`) are no longer dropped during `claude --to cursor` full-mirror sync. `read_plugin_assets` now emits a minimal manifest with `name` / `version` from the cache layout, `description` from the README's first prose line (or a documented fallback), empty component arrays, and a `_synthesized: true` audit marker. Real manifests are never overwritten; synthesis is gated to `full_mirror=true` so skill-mirror targets stay untouched. See [Sync Guide → Plugin Assets and Manifest Synthesis](sync-guide.md#plugin-assets-and-manifest-synthesis).
- **Testing: Pin manifest-synthesis contract**: Three new and strengthened tests in `crates/sync/src/adapters/claude/mod.rs` lock description sourcing, no-README fallback, and full-mirror gating against silent regressions; the pre-existing `read_plugin_assets_does_not_synthesize_when_real_manifest_present` continues to guard real-manifest preservation.

## 0.8.0 (2026-04-28)

- **Feature: Cold-Window Real-Time Analysis (`skrills cold-window`)**: New continuously-refreshing analysis surface. Each tick re-reads authoritative state, runs a 4-tier alert policy with hysteresis and min-dwell, ranks hints via a recency-weighted multi-signal scorer, attributes tokens per source (skill / plugin / MCP / conversation), and gates external research fetches through an AlertManager-style dispatcher with restart-resilient quota persistence at `~/.skrills/research-quota.json`. v0.8.0 ships browser mode (`--browser`); the TUI panes are fully implemented as library code and mount in a follow-up. Token thresholds are research-backed: 20K Advisory, 50K Caution, 80% Warning, 100% kill-switch. See [`Cold-Window Real-Time Analysis`](cold-window.md) for the user guide.
- **Testing: Release-Consistency Invariants**: Filesystem-walking parity tests guard against workspace version drift and `plugin.json`/`marketplace.json` manifest drift. Five invariants: crate versions agree, `plugin.json` version matches workspace, registered commands exist on disk, top-level command count matches `plugin.json.commands.length`, and `marketplace.json` plugin entries agree with the workspace and have valid `source` paths. Pattern adapted from `claude-night-market` v1.9.3.
- **Makefile: `release-consistency` Target**: Focused pre-tag verification entry point (`make release-consistency`).

## 0.7.7 (2026-04-15)

- **Refactor: Manifest-Only Plugin Sync**: `write_plugin_assets` now writes manifests to `plugins/local/<plugin>/.cursor-plugin/plugin.json` instead of mirroring the full cache. Cursor discovers plugin content natively from `~/.claude/plugins/cache/`. Stale plugin directories are pruned automatically.
- **NEW: Plugin-Aware Skill Writing**: Skills from plugins write to `plugins/local/<plugin>/skills/` so Cursor's plugin system discovers them. Manifests are auto-created per plugin.
- **NEW: `PluginOrigin` Type**: Tracks which plugin an artifact came from (name, publisher, version). Enables plugin-aware writing in target adapters.
- **NEW: Validation Cache**: SQLite-backed cache for offline `skrills validate` with staleness indicators (fresh/recent/aging/stale).
- **NEW: Network Detection**: `NetworkStatus` module detects connectivity with configurable timeout for graceful offline degradation.
- **NEW: GitHub Action**: Reusable composite action (`.github/actions/validate-skills/`) validates skills in PRs with configurable targets, strictness, and annotation output.
- **NEW: Interactive Sync Preview**: `SyncParams.interactive` field enables per-file accept/reject before writing (scaffolded, CLI wiring pending).
- **Refactor: `strum` Derives**: `NodeKind` and `EdgeKind` use `strum::EnumIter` and `strum::EnumCount` instead of manual `all()` methods.
- **Fix: `cargo fmt`**: Resolved formatting violations in claude adapter, cursor tests, and knowledge graph timestamp parser.
- **Fix: Marketplace Manifest**: Updated `.claude-plugin/marketplace.json` from stale 0.6.1 to 0.7.7 with correct tool count (36) and Cursor mention.
- **Testing**: 8 manifest-sync and stale-plugin pruning tests. Snake_case normalization tests for async research tools. 21 validation cache tests. 5 network detection tests.

## 0.7.6 (2026-04-12)

- **NEW: Plugin Assets Sync**: Cursor sync now mirrors plugin runtime scripts, binaries, and source packages from `~/.claude/plugins/cache/` to `~/.cursor/plugins/cache/`. Preserves directory hierarchy so skills can reference companion scripts at the same relative paths.
- **NEW: `PluginAsset` Type**: Sync schema type with publisher, plugin name, version, relative path, content, hash, and executable permission tracking.
- **NEW: Claude Adapter `read_plugin_assets()`**: Walks the plugin cache collecting all files except those handled by other sync paths (`skills/`, `commands/`, `agents/`) and runtime artifacts.
- **NEW: Cursor Adapter `write_plugin_assets()`**: Writes plugin assets with hash-based change detection and executable permission preservation.
- **Testing**: 18 new tests covering plugin asset read/write, exclusion rules, version picking, executable detection, and integration flows.

## 0.7.5 (2026-04-07)

- **Refactor: Research Handlers**: Serde-based enum parsing, module-level imports, and hardened error handling for research MCP tools.
- **Fix: Error Reporting**: `search-papers` now returns `is_error: true` when all sources fail. PDF downloads validate HTTP status. Unpaywall errors are logged.
- **Refactor: Knowledge Graph Timestamps**: `Node.created_at` uses `OffsetDateTime` with RFC 3339 serde instead of raw strings.
- **Fix: Snake-Case Tool Names**: All 36 MCP tools accept both kebab-case and snake_case names via universal normalization in `call_tool()` dispatch.
- **Fix: Legacy Timestamp Fallback**: `parse_rfc3339` falls back to SQLite's `datetime('now')` format for pre-0.7.5 knowledge graph databases, treating legacy timestamps as UTC.
- **Refactor: Cache Directory Dedup**: `ResearchCache::open()` delegates to `Self::cache_dir()`, eliminating duplicated path logic.
- **Testing**: Enum round-trip tests for `NodeKind` and `EdgeKind`, cache directory creation test, legacy and RFC 3339 timestamp parse tests.

## 0.7.4 (2026-04-02)

- **NEW: Research MCP Tools**: 9 tools expose the `tome` crate over MCP: `search-papers`, `search-discussions`, `resolve-doi`, `fetch-pdf`, `query-knowledge-graph`, `add-knowledge-node`, `link-knowledge`, `track-citations`, `resolve-contradiction` (27 → 36 tools).
- **Fix: Paper Model**: Refined `Paper` model fields and research handler argument parsing.

## 0.7.3 (2026-03-29)

- **NEW: MCP Tool Filtering**: `allowed_tools`/`disabled_tools` fields on `McpServer` synced across all four adapters.
- **NEW: MCP Servers Dashboard**: TUI and browser dashboards show MCP server name, source, transport, and tool filters. New `/api/mcp-servers` REST endpoint.
- **Fix: Configurable Unpaywall Email**: `UnpaywallClient::new()` accepts a custom email, replacing the hardcoded default.
- **Fix: `OffsetDateTime` for Discussions**: `Discussion::created_at` uses `time::OffsetDateTime` with RFC 3339 serde instead of a raw string.
- **Fix: SQL Upsert**: Knowledge graph and citation tracker `INSERT OR REPLACE` replaced with `ON CONFLICT DO UPDATE` to preserve timestamps and metadata.
- **Refactor**: Promoted `split_frontmatter` to shared adapter utilities for cross-adapter reuse.
- **Testing**: Parser tests for five `tome` API clients, Cursor adapter edge cases, sync error paths, serde roundtrip tests, MCP tool-filtering roundtrip tests, dashboard MCP panel tests, and API integration tests.

## 0.7.2 (2026-03-25)

- **Fix: Cursor Sync Reliability**: Hardened bidirectional sync for Cursor adapter across agents, commands, rules, and skills.
- **NEW: Shorthand Sync Commands**: `/sync-from-cursor`, `/sync-from-claude`, `/sync-from-copilot` slash commands.
- **NEW: `tome` Research Crate**: Academic paper search, citation extraction, knowledge graph, and PDF retrieval.
- **CLI**: `--open` enforces `--http`; all sync commands accept Cursor as source/target.
- **Testing**: Extended Cursor adapter and CLI test coverage.

## 0.7.1 (2026-03-21)

- **NEW: `multi-cli-agent` Command**: Agent launching with automatic Claude/Codex backend routing.
- **NEW: `--open` Flag**: Auto-launch browser dashboard on `skrills serve`.
- **HTTP Transport**: Port fallback (up to 10 consecutive ports) when default port is busy.
- **Dashboard**: Light-mode support for the browser dashboard.
- **Testing**: Edge-case coverage for dashboard navigation, CLI backend resolution, and port binding.

## 0.7.0 (2026-03-19)

- **NEW: Cursor IDE Support**: Full bidirectional sync for `.cursor/` (rules, skills, commands, agents, hooks, MCP).
- **NEW: Rules Sync**: Maps Cursor `.mdc` files with mode derivation (`alwaysApply`, glob-scoped, agent-requested) to/from Claude and Copilot instruction formats.
- **NEW: MCP Tools**: `sync-from-cursor` and `sync-to-cursor` (25 → 27 tools).
- **NEW: CLI Flags**: `--from cursor` and `--to cursor` for sync commands.
- **Refactor**: Extracted shared adapter utilities and reworked orchestrator for four-way sync routing.
- **Architecture**: ADR 0006 documents the Cursor rules mapping strategy.

## 0.6.1 (2026-03-05)

- **Fix**: Tests now use distinct filenames instead of case-only differences to avoid collisions on case-insensitive filesystems (macOS APFS/HFS+).
- **Internal**: Bumped all workspace crate versions to 0.6.1 and updated MCP tool count to 25.

## 0.6.0 (2026-02-15)

- **Discovery**: Frontmatter-based skill deduplication across roots using `name` field and Jaccard similarity on descriptions. Skills with matching frontmatter identity are consolidated regardless of path differences.
- **Dashboard**: Sortable skills panel (press `s` to toggle alphabetical/discovery order), stateful list scrolling, and multi-location display showing all roots where a skill was discovered.
- **Dashboard**: Extracted `SkillLocation` struct to track per-skill discovery sources and paths. Metrics panel shows location count and source details.
- **Fix**: Corrected plugin.json command paths from `../commands/` to `./commands/`.

## 0.5.6 (2026-01-28)

- **Testing**: Added BDD-style unit tests for skill management modules (deprecation, pre-commit, profiling, rollback, usage-report) covering serialization, parsing, and validation logic.

## 0.5.5 (2026-01-26)

- **NEW: TLS Certificate Management**: Added `skrills cert` subcommand with `status`, `renew`, and `install` operations. Certificate validity is shown on server startup.
- **Refactor: Copilot Adapter**: Split monolithic `copilot.rs` into focused modules (agents, commands, mcp, paths, preferences, skills, utils, tests) for improved maintainability.
- **Testing**: Added unit tests for certificate parsing including missing file handling, valid PEM parsing, and invalid PEM detection.

## 0.5.4 (2026-01-25)

- **Testing**: Added BDD-style tests for configuration loading and directory validation
- **Documentation**: Updated README command count to 37 and added skill management section

## 0.5.3 (2026-01-23)

- **Docs**: Trimmed README with navigation links and simplified installation section.
- **NEW: Config File Support**: Added `--config` flag and `skrills.toml` config file for persistent server settings.
- **NEW: TLS Auto-Generation**: Generate self-signed TLS certificates with `--tls-generate` for development HTTPS.

## 0.5.2 (2026-01-22)

- **NEW: HTTP Transport for MCP Servers**: Added support for HTTP-type MCP servers (like context7) which use `type="http"` with `url` and `headers` fields instead of `command/args/env`.
- **Dependency Cleanup**: Removed unused dependencies (`pastey`, `sha2`, `flate2`) from `crates/server`, `regex` from `crates/intelligence`, `anyhow` from `crates/analyze`, `thiserror` from `crates/sync` and `crates/subagents`.
- **Dead Code Removal**: Removed unused methods from `SkillCache` and unused imports from metrics and test modules.
- **Bug Fix**: Filter whitespace-only descriptions at extraction point (not just empty strings).
- **Improved**: Skill discovery summary log changed from debug to info level for better observability.
- **Testing**: Added 5 new tests for multi-word description matching (first/middle/last word, special characters, long descriptions).

## 0.5.1 (2026-01-21)

- **Refactor: Skill Trace Commands**: Split monolithic `/skill-trace` into three focused commands:
  - `/skill-trace-enable` - Enable tracing with instrumentation
  - `/skill-trace-disable` - Disable tracing and cleanup
  - `/skill-trace-status` - Check current tracing state
- **Refactor: Test Utils Crate**: Extracted shared test infrastructure into `crates/test-utils/`.
- **Code Quality**: Sorted command registrations alphabetically in plugin.json.
- **Docs**: Cleaned up `docs/audit-logging.md`.

## 0.5.0 (2026-01-20)

- **NEW: GitHub Copilot CLI Support**: Full bidirectional sync for `~/.copilot` (skills, MCP servers, preferences).
- **NEW: Agent Sync**: Sync Claude Code subagents to Copilot with format transformation (removes `model`/`color`, adds `target: github-copilot`).
- **NEW: CLI Flags**: Added `--from copilot` and `--to copilot` for sync commands.
- **NEW: MCP Tools**: `sync-from-copilot`, `sync-to-copilot`, all 6 source→target skill sync combinations.
- **NEW: Validation Target**: `--target copilot` for skill validation.
- **Testing**: 20 Copilot sync integration tests.

## 0.4.12 (2026-01-16)

- **Testing**: Added 59 new tests across tool_schemas (20), sync report (20), and validation common (19) modules.

## 0.4.11 (2026-01-15)

- **Refactor**: Improved test infrastructure with RAII guards (`EnvVarGuard`, `TestFixture`).
- **Bug Fix**: Logging for silent failure path in skill validation; `saturating_mul` for timestamp overflow.
- **Docs**: Consolidated 14 documentation files from bulleted lists to flowing prose.

## 0.4.10 (2026-01-15)

- **NEW: Confidence Type**: Type-safe `Confidence` newtype with clamping (0.0-1.0) for recommendations.
- **Improved: Observability**: Added tracing for behavioral and comparative recommendation modules.
- **NEW: Auto-Persist**: `--auto-persist` flag and `SKRILLS_AUTO_PERSIST` env var for automatic analytics caching.

## 0.4.9 (2026-01-12)

- **NEW: MCP Gateway**: Context-optimized tool loading via lazy schema loading.
- **NEW: Analytics Persistence**: Export/import analytics via `export-analytics` and `import-analytics`.
- **NEW: HTTP Security Options**: Added `--auth-token`, `--tls-cert`, `--tls-key`, `--cors-origins` flags.

## 0.4.8 (2026-01-10)

- **NEW: Skill Description Caching**: Optional `description` field in `SkillMeta` for richer fuzzy search.
- **Improved: Fuzzy Search**: Matches against descriptions in addition to names.

## 0.4.7 (2026-01-09)

- Version bump to republish after v0.4.6 tag protection issue.

## 0.4.6 (2026-01-08)

- **Bug Fixes**: Address 14 issues including warnings for skipped deps, YAML line/column info, SAFETY comments.
- **Testing**: Add 282 new tests across multiple modules.
- **Documentation**: Add audit-logging.md covering security events and SIEM integration.

## 0.4.5 (2026-01-03)

- **Testing**: Added tests for tool handler functions.

## 0.4.4 (2026-01-02)

- **NEW: Empirical Skill Creation**: Generate skills from session patterns via `--method empirical`. Mines Claude Code/Codex CLI history for successful tool sequences and failure anti-patterns.
- **NEW: Comparative Recommendations**: Deviation scoring compares actual vs expected outcomes per skill category (Testing, Debugging, Documentation, etc.).
- **NEW: Behavioral Analytics**: Extract tool calls, file access patterns, and session outcomes from history.
- **Improved: Install Script**: User-scoped MCP registration (`--scope user`) with better error capture.

## 0.4.3 (2025-12-31)

- **NEW: HTTP Transport**: `--http` flag for HTTP transport instead of stdio.
- **Runtime Configuration**: HTTP flag is runtime-checked, not compile-time gated.
- **Default**: HTTP transport enabled by default in release builds.

## 0.4.2 (2025-12-29)

- **NEW: Fuzzy Skill Search**: Added `search-skills-fuzzy` MCP tool with trigram-based similarity matching for typo-tolerant skill discovery.
- **Example**: Query "databas" will find skills named "database" with high similarity scores.
- **Parameters**: `query` (search term), `threshold` (similarity cutoff, default 0.3), `limit` (max results).

## 0.4.1 (2025-12-27)

- **Hashing**: Switched file hash algorithm to blake2b-256 for improved performance and security.
- **CI/CD**: Improved error handling in publish verification workflow.
- **Documentation**: Added README for the intelligence crate.

## 0.4.0 (2025-12-24)

- **NEW: Intelligent Skills**: Added `skrills-intelligence` crate with project context analysis, skill recommendations, and skill creation.
- **NEW: Project Context Detection**: Automatically detect languages, frameworks, and project type from README and git history.
- **NEW: Smart Recommendations**: Context-aware skill recommendations based on project profile and usage analytics.
- **NEW: Skill Creation**: Create new skills via GitHub search or LLM generation with project context.
- **NEW: Usage Analytics**: Parse Claude Code and Codex CLI history for skill usage patterns.
- **Security**: Path traversal guard, GitHub query injection sanitization, CLI binary name validation.

## 0.3.5 (2025-12-21)

- **NEW: Agent Discovery**: Added `list-agents` MCP tool for discovering available agents with metadata caching.
- **NEW: Run Events Polling**: Added `get-run-events` MCP tool for polling-based event retrieval.
- **NEW: Codex CLI Adapter**: Subprocess execution of Codex CLI agents via `CodexCliAdapter`.
- **NEW: Smart Routing**: Automatic backend selection based on `agent_id` parameter.
- **NEW: Model Mapping**: Cross-platform model preference sync for consistent agent configuration.
- **Error Handling**: Structured `CliError` enum with better error messages; logging for silent failures.
- **Testing**: Integration tests for subagent workflow.

## 0.3.4 (2025-12-19)

- **NEW: Skill Recommendations**: Added `skrills recommend` CLI command and `recommend-skills` MCP tool for suggesting related skills based on dependency graph relationships (dependencies, dependents, and siblings).
- **Options**: `--limit` for max recommendations, `--include-quality` for quality scores, `--format` for text/json output.

## 0.3.3 (2025-12-18)

- **NEW: Metrics Command**: Added `skrills metrics` CLI command and `skill-metrics` MCP tool for aggregate statistics including quality distribution, dependency graphs, and token usage.
- **NEW: Makefile Targets**: Added `make status`, `make install`, `make test-coverage`, `make security`, and `make deps-update` for developer workflows.
- **Dependency Graph**: Metrics include hub skill detection and orphan count from the dependency analysis.

## 0.3.2 (2025-12-17)

- **NEW: Dependency Resolution**: Skill dependency tracking via YAML frontmatter with semver constraints, circular dependency detection, and source pinning.
- **NEW: Skill Loading Trace**: Diagnostic tools for debugging skill loading (`skill-loading-status`, `skill-loading-selftest`, trace enable/disable).
- **Dependency Syntax**: Simple, structured, and compact syntax forms for declaring dependencies.
- **Optional Dependencies**: Configurable behavior for optional dependencies.
- **Extended Validation**: Dependency-related validation issues in the validate crate.
- **BREAKING**: rmcp updated to 0.10 (removed deprecated `info()` method).
- **BREAKING**: `SkillSource` enum now requires wildcard pattern matching.

## 0.3.1 (2025-12-13)

- **NEW: Validation Crate** (`skrills-validate`): Validate skills for Claude Code (permissive) and Codex CLI (strict frontmatter requirements). Includes auto-fix capability to add missing frontmatter.
- **NEW: Analysis Crate** (`skrills-analyze`): Token counting, dependency analysis, and optimization suggestions for skills.
- **NEW: CLI Commands**: Added `skrills validate` and `skrills analyze` commands for skill quality assurance.
- **NEW: MCP Tools**: Added `validate-skills` and `analyze-skills` tools to the MCP server.
- **Architecture Pivot**: Removed redundant skill-serving functionality now that Claude Code and Codex CLI have native skill support. Skrills now focuses on validation, analysis, and sync.
- **Tests**: Added 53 tests for bidirectional skill sync.
- **REMOVED**: Autoload functionality (`autoload.rs`, `emit.rs`).
- **REMOVED**: CLI commands: `list`, `list-pinned`, `pin`, `unpin`, `auto-pin`, `history`, `emit-autoload`, `render-preview`.
- **REMOVED**: MCP tools: `list-skills`, `autoload-snippet`, `render-preview`, `runtime-status`, `set-runtime-options`, `pin-skills`, `unpin-skills`, `refresh-cache`.

## 0.3.0 (2025-12-12)

- **NEW: Subagents Module**: Subagent functionality with MCP server support via `list-subagents`, `run-subagent`, and `get-run-status` tools.
- **NEW: Backend Support**: Dual backend support for both Claude-style and Codex-style subagent execution.
- **NEW: Sync Infrastructure**: Cross-agent sync orchestration with `SyncOrchestrator` and adapters for Claude/Codex.
- **Documentation**: Added AGENTS.md with subagent usage examples.
- **BREAKING**: Removed the gateway crate and related functionality. Replaced with simpler MCP server integration.
- **Security Fix**: Updated `rmcp` from 0.9.1 to 0.10.0, replacing unmaintained `paste` with `pastey`.

## 0.2.2 (2025-12-04)

- **Focus on Claude Code**: Simplified integration to focus on Claude Code hook-based skill injection.
- **Installer Improvements**: Added `--client claude` flag and `SKRILLS_CLIENT` environment variable.
- Aligned workspace crates to version 0.3.0.

## 0.2.1 (2025-11-26)

- **Publishing**: Cargo publishing workflow with dependency validation and dry-run checks.
- **Release**: Automated crate publishing to crates.io.
- **Testing**: Improved test isolation in server module.
- **Documentation**: Updated formatting and clarity.

## 0.2.0 (2025-11-26)

- **Refactoring**: Reorganized from monolithic to modular architecture.
- **Renaming**: Project renamed from "codex-mcp-skills" to "skrills".
- **Modular Architecture**: New workspace with `discovery`, `state`, and `server` crates.
- **CI/CD**: Added code coverage workflow and public API change checks.
- **Documentation**: Added Mermaid diagrams for architecture visualization.

## 0.1.x Releases

See [full changelog](https://github.com/athola/skrills/blob/master/docs/CHANGELOG.md) for details on earlier releases including:
- 0.1.14: Doctor diagnostics, `--trace-wire` logging
- 0.1.13: Installer archive filtering improvements
- 0.1.12-0.1.0: Initial releases with installer, mdBook, and CI/CD setup