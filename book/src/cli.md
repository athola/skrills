# CLI Reference

Commands organized by task.

## Checking Your Skills

### validate

Verify skills work with Claude Code, Codex CLI, or both:

```bash
skrills validate                              # Check all skills for both platforms
skrills validate --target codex               # Check Codex compatibility only
skrills validate --target codex --autofix     # Auto-fix missing frontmatter
skrills validate --format json --errors-only  # Machine-readable output
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--skill-dir <DIR>` | Check a specific directory (default: all discovered skills) |
| `--target <TARGET>` | `claude`, `codex`, `copilot`, `all`, or `both` (Claude and Codex; default: `both`) |
| `--autofix` | Add missing frontmatter automatically, except in installed plugins and sync's mirror copies |
| `--backup` | Create backups before autofix |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |
| `--errors-only` | Hide passing skills |
| `--watch` | Revalidate each `SKILL.md` as it changes, until Ctrl+C |
| `--debounce-ms <MS>` | Wait this long after a change before revalidating (default: `300`) |

`validate` exits non-zero when any skill has an error, cannot be read, or
could not be auto-fixed, so a script or CI step can gate on the exit code.
`--watch` keeps running and prints results as files change, so it refuses
`--autofix` and `--format json`. When the file watcher itself reports an error
it prints a warning, since a change may have been missed; save the file again
or run `skrills validate`.

### analyze

Find skills that consume too many tokens or need optimization:

```bash
skrills analyze                               # Analyze all skills
skrills analyze --min-tokens 1000             # Show only large skills
skrills analyze --suggestions                 # Get optimization tips
skrills analyze --format json                 # Machine-readable output
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--skill-dir <DIR>` | Analyze a specific directory (default: all discovered skills) |
| `--min-tokens <N>` | Filter to skills exceeding this count |
| `--suggestions` | Include optimization recommendations |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |

### metrics

Get aggregate statistics about your skill collection:

```bash
skrills metrics                               # Summary statistics
skrills metrics --format json                 # Machine-readable output
skrills metrics --include-validation          # Include pass/fail counts (slower)
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--skill-dir <DIR>` | Include a specific directory (default: all discovered skills) |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |
| `--include-validation` | Include validation pass/fail counts |

**Output includes:**
- Skill counts by source (claude, codex, marketplace)
- Quality distribution (high/medium/low based on quality scores)
- Dependency statistics (total edges, orphan count, hub skills)
- Token usage (total, average, largest skill)

## Syncing Between Claude and Codex

### sync-all

Sync everything between Claude Code and Codex CLI:

```bash
skrills sync-all --from claude                        # Copy everything from Claude
skrills sync-all --from claude --skip-existing-commands  # Keep local commands
skrills sync-all --dry-run                            # Preview without changing
skrills sync-all --interactive                        # Diff each change, accept or reject it
skrills sync-all --from claude --validate             # Refuse to sync skills that do not validate
skrills sync-all --from claude --autofix --dry-run    # Check what autofix would leave, write nothing
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--from` | Source CLI: `claude`, `codex`, `copilot`, `cursor`, or the name of a [custom adapter](custom-adapters.md) (default: `claude`) |
| `--to` | Target CLI, same values; omitted, syncs to every other built-in CLI (a custom adapter is written only when named) |
| `--dry-run` | Preview changes without writing |
| `--skip-existing-commands` | Keep existing commands on target side |
| `--include-marketplace` | Include marketplace content from uninstalled plugins (`SKRILLS_INCLUDE_MARKETPLACE`) |
| `--keep-versions` | Keep files an older plugin version wrote and flat skill copies the plugin mirror supersedes; by default sync mirrors the newest version and removes what it no longer ships |
| `--exclude-plugins <NAMES>` | Comma-separated plugin names whose skills and assets are not synced (`SKRILLS_EXCLUDE_PLUGINS`) |
| `--validate` | Validate the source skills before any target is written |
| `--autofix` | Add missing frontmatter to the source skills, then validate as `--validate` does |
| `--interactive` | Show a diff for each new or changed item and ask Accept or Reject; only accepted items are written. Needs a terminal |

With `--interactive`, every question for a target is asked before that
target's first write, so Esc or Ctrl-C writes none of its items. Targets
are synced one after another, so when `--to` is omitted the targets synced
before the cancelled one keep their changes; the error lists each target
as `ok` or failed, and `skrills sync-rollback` undoes the whole run. Items
already in sync are not asked about. Rejecting a changed item keeps the
target's copy; rejecting a new item skips it. An item that appears or
changes in the source while you answer is not written and is reported as
not confirmed. These categories are asked per item: commands and MCP
servers on every built-in target, agents on Claude, Copilot and Cursor,
the model preference, and Copilot instructions. Skills, hooks, Claude and
Cursor instructions, Codex agents and the plugin mirror rewrite files when
written (frontmatter, marker files, merged blocks), so each is one
question for the whole category, and rejecting it skips its writer.
Rejecting the plugin mirror also keeps the flat skill copies it would
replace. Without a terminal `--interactive` fails before anything is
written. With `--dry-run` it only previews and asks nothing.

### Conflicts

After each non-dry sync, skrills records per item (kind and name) the
hash of the source copy and of the target copy it wrote, in
`~/.skrills/sync-state/<platform>-<root hash>.json`. Only hashes are kept.
A later sync reports a conflict when the source and the target copy both
differ from those hashes and from each other. A target with no record
(a first sync) never has conflicts. A record skrills cannot use (corrupt,
unreadable, or written by a newer version) is left as it is, conflicts are
not checked, and the report says so. When one phase fails, the phases that
wrote still update their records, and the failed phase's conflicts are
not reported as overwritten. Commands, skills, agents, hooks,
instructions and MCP servers are covered; the model preference and plugin
assets are not.

- **Plain sync:** the source still overwrites. The report gets a warning
  naming the items whose target edits were lost, and that
  `skrills sync-rollback` can undo it. With `--dry-run` the warning says
  the sync would overwrite them, and nothing is written.
- **`--interactive`:** a conflicting item is shown as two columns, target
  left and source right, fitted to the terminal width (100 columns when
  the size is unknown). Choose Keep source (overwrite), Keep target (leave
  the target's copy) or Abort (stop before this target is written). A
  whole-category prompt says how many of its items conflict.
- **Resolution log:** each choice you make is appended to
  `~/.skrills/sync-state/resolutions.jsonl` as one JSON line (timestamp,
  target key, kind, name, choice `keep_source` or `keep_target`, scope
  `item` or `category`, source and target hashes). It holds no content.
  Dry runs, aborted runs and plain syncs record no resolutions.

With `--validate` or `--autofix`, the `--from` skill tree is validated for
the strictest of the targets being synced (Codex and Copilot are stricter
than Claude and Cursor) before the first target is touched. Any remaining
error aborts every target, with nothing written. `--autofix` rewrites the
source skills in place, without a backup, before validating; under
`--dry-run` it only checks what the fix would leave and rewrites nothing.

### sync-status

Preview what would change before syncing:

```bash
skrills sync-status --from claude
```

### sync-rollback

Every `sync`, `sync-all`, `sync-commands`, `sync-mcp-servers`,
`sync-preferences`, `sync-agents`, `mirror`, TUI sync, MCP sync and
`prune --apply` snapshots what it is about to overwrite or delete, so a bad
run can be undone (`sync-pull` writes nothing yet, so it takes no snapshot):

```bash
skrills sync-rollback            # Restore the most recent snapshot
skrills sync-rollback --list     # Show snapshots, newest first, with timestamps
skrills sync-rollback <NAME>     # Restore a snapshot named in --list
skrills sync-rollback --force    # Also restore files changed since the sync
```

Snapshots live in `~/.skrills/snapshots/<UTC timestamp>/` as a JSON-lines
`manifest.jsonl` plus the prior bytes of each touched file, so only changed
files are stored. The directory is mode `0700` and its files `0600`, because
configs can hold secrets. A dry run takes no snapshot, and a sync that
changes nothing leaves none. A sync that only creates empty directories
keeps its snapshot, so rollback can remove them. `sync-all` takes one snapshot for the whole
invocation, covering every target.

Rollback restores prior bytes and permissions, deletes files the sync
created, and touches only paths listed in the manifest. A symlink is kept as
its link target, never followed: a write through a link records the file it
points to, and a link the sync removed or replaced is recreated exactly.
A fifo, socket or device file cannot be kept; rollback skips it and names it
in the output.

The manifest also records what each path held when the sync finished. If a
file no longer matches that, because you edited, deleted or replaced it
after the sync, rollback keeps your version and lists it as changed since
the sync. `--force` restores those files too, discarding the later change.
Rolling back an older snapshot also accepts what the newest later sync left
at a path, so files skrills itself rewrote since are restored without
`--force`; only content that matches neither is kept as your change.
A path with no such record (recording it failed) is restored only while it
still holds what it held before the sync; anything else there is kept as
changed since the sync. A path already back in its prior state is never
reported as changed, so rerunning a rollback is safe. A config file's
`.skrills-bak` backup is part of the
snapshot: rollback puts back the previous backup, or removes one the sync
created. A manifest path that is not absolute or contains `..`, or saved
content that is missing or no longer matches its hash, refuses the whole
rollback before anything changes. Directories a
sync created are removed after the files, deepest first, but only when they
are empty; one you have since put files in is left and named in the output.
A file the sync turned into a directory comes back once that directory is
empty again. Restoring a file replaces a symlink you put at its path rather
than writing through it, and the file never has looser permissions than
its saved mode. When one path cannot be restored, the rest still are; the
output names each failed path and `sync-rollback` exits non-zero. The
snapshot is kept after a rollback.

While a sync is still writing its snapshot, `sync-rollback` skips it and
picks the newest finished one, refuses it by name, and pruning leaves it
alone. A sync that was killed releases its snapshot at once, so it can be
rolled back. One killed before it changed anything leaves an empty snapshot,
which is skipped too. The output names every snapshot skipped. When all of
them are empty there is nothing to undo, and `sync-rollback` says so and
exits non-zero. A snapshot whose manifest cannot be read is never skipped:
that is an error, so an older sync is not undone by mistake.

Snapshots older than 30 days are pruned at the start of the next sync. Set
`SKRILLS_SNAPSHOT_RETENTION_DAYS` to change the period.

### Individual Sync Commands

Sync specific items when you don't want everything:

```bash
skrills sync                          # Skills only (alias: sync-from-claude)
skrills sync-commands --from claude
skrills sync-mcp-servers --from claude
skrills sync-preferences --from claude
```

`--from` and `--to` of these commands, `sync-all` and `sync-status` also take the name of a [custom adapter](custom-adapters.md). An unknown name fails and lists the built-in and configured names.

**Technical notes:**
- Every sync from Claude honors `SKRILLS_MIRROR_SOURCE` to change the source root. MCP servers still come from `~/.claude.json`
- Every sync, `mirror` and the MCP sync tools leave out the plugins named in `SKRILLS_EXCLUDE_PLUGINS`
- Commands are copied byte-for-byte, preserving non-UTF-8 files without re-encoding
- Use `--skip-existing-commands` to preserve local command customizations

### mirror

Copy Claude assets to Codex defaults and refresh the agent list in
`~/.codex/AGENTS.md`:

```bash
skrills mirror                           # Full mirror
skrills mirror --skip-existing-commands  # Preserve existing commands
skrills mirror --dry-run                 # Preview changes (hashes sources, reports intended writes)
```

## Running the MCP Server

### serve

Start skrills as an MCP server (used by Claude Code, Codex CLI, Copilot CLI, and Cursor):

```bash
skrills serve                             # MCP server over stdio
skrills serve --http 127.0.0.1:3000 --open      # Browser dashboard with auto-launch
skrills serve --http 127.0.0.1:8080             # HTTP on a specific address and port
skrills serve --http 127.0.0.1:3000 --tls-auto  # HTTPS with auto-generated cert
skrills serve --watch                     # Auto-reload on file changes
skrills serve --cache-ttl-ms 300000       # 5-minute cache
skrills serve --skill-dir ~/.custom/skills  # Custom skill directory
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--http <BIND_ADDR>` | Serve MCP over HTTP, with the REST API and browser dashboard, on this address (for example `127.0.0.1:3000`); there is no separate port flag |
| `--open` | Auto-launch the browser dashboard after starting (requires `--http`) |
| `--tls-auto` | Generate self-signed TLS cert for HTTPS in development |
| `--allowed-hosts <HOSTS>` | Extra `Host` values the MCP transport accepts, on top of `localhost`, `127.0.0.1` and `::1` |
| `--skill-dir <DIR>` | Additional skill directory to include |
| `--cache-ttl-ms <N>` | Discovery cache TTL in milliseconds |
| `--watch` | Enable live filesystem invalidation (stdio only; refused with `--http`, so restart an HTTP server to pick up skill changes) |
| `--auth-token <TOKEN>` | Require `Authorization: Bearer <TOKEN>` on HTTP requests (`SKRILLS_AUTH_TOKEN`); unset, no auth |
| `--tls-cert <PATH>` / `--tls-key <PATH>` | Serve HTTPS with this PEM certificate and key; each requires the other (`SKRILLS_TLS_CERT`, `SKRILLS_TLS_KEY`) |
| `--cors-origins <ORIGINS>` | Comma-separated allowed CORS origins (`SKRILLS_CORS_ORIGINS`); unset, no CORS |
| `--list-tools` | Print the available MCP tools and exit |
| `--trace-wire` | Dump raw MCP initialize traffic as hex and UTF-8 for debugging (`SKRILLS_TRACE_WIRE`) |

Closing the terminal stops a foreground server and the runs it started, as
Ctrl-C does. Start it with `nohup` to keep it running.

With `--auth-token`, the dashboard page and its static files load without
the token, but every API call needs it. Open the dashboard as
`http://127.0.0.1:3000/#token=<TOKEN>` (the fragment never leaves the
browser), or enter the token when the page prompts after its first
rejected request.

To open the dashboard from a phone, keep the server on loopback with a token
and let a private network carry it. With [Tailscale](https://tailscale.com),
on both the machine and the phone:

```bash
skrills serve --http 127.0.0.1:3002 --auth-token <TOKEN>
sudo tailscale serve --bg --https=8443 http://127.0.0.1:3002
```

Then open `https://<machine>.<tailnet>.ts.net:8443/#token=<TOKEN>`. Tailscale
Serve is reachable only from your tailnet; do not use `tailscale funnel`, which
puts the page on the public internet. Any other private network or HTTPS
reverse proxy works the same way. MCP clients that connect through it also need
the public hostname in `--allowed-hosts`.

The MCP transport validates the inbound `Host` header and accepts only
`localhost`, `127.0.0.1` and `::1` unless told otherwise. That is what stops a
page on an attacker's domain from resolving to your loopback address and
driving the server through your browser. Binding a non-loopback address needs
the hostname clients actually use:

```bash
skrills serve --http 0.0.0.0:8080 --allowed-hosts skrills.internal:8080
```

Supplied hosts are added to the loopback set, never substituted for it.
The same list is settable in the config file as `allowed_hosts` under
`[serve]`, or through `SKRILLS_ALLOWED_HOSTS`.

`recommend-skills-smart`, `analyze-project-context` and `suggest-new-skills`
take a `project_dir` from the client and read that directory, and
`create-skill` reads one when passed. To limit which directories they may read, list the allowed
roots in `~/.skrills/config.toml`:

```toml
[serve]
project_roots = ["~/src", "/work"]
```

A `project_dir` outside every root is refused with an `invalid_params` error
naming the setting. Both sides are canonicalized before the check, so `..`
segments and symlinks are judged by where they lead, and a `project_dir` that
does not exist is refused too. `~` expands to your home directory. When
`project_roots` is unset, any directory is accepted, and `serve --http` on a
non-loopback address logs a warning at startup. The check applies only to a
`project_dir` the client passes; when it passes none, the tools use the
server's working directory. The `skill_dir` of `publish-skill` is limited in
the same way.

The MCP server exposes 42 core tools (54 with the default subagent and gateway features) for validation, analysis, sync, intelligence, marketplaces, and research directly to your AI assistant. The HTTP mode serves a browser dashboard with skill usage, recent activity, MCP servers and installed skills.

While it runs, `serve --http` reads new Claude Code (`~/.claude/projects`) and
Codex (`~/.codex/sessions`) transcripts every minute and records each skill
load. The dashboard and `GET /api/metrics/loads` report, per skill and per CLI:

- **loads**: times the skill entered a context. Loading it again while it is
  still there does not count; loading it after a compaction dropped it does.
- **sessions**: distinct sessions with at least one load.

Codex records no skill event, so for Codex a load is a shell command that prints
an installed `SKILL.md`: `cat` and similar, or `Get-Content` and `type` on
Windows.

Prompt text is not stored. Loads stay in `~/.skrills/metrics.db` after the
transcripts are deleted, with no time limit; see
[Usage Metrics](persistence.md#usage-metrics) for what it holds and how to
delete it.

Skrills can generate a self-contained HTML portal (`skrills-portal.html`) via the `html-portal-generator` skill. It works offline without a running server and includes a skills browser, validator with autofix, token analyzer, cross-CLI converter, and full CLI/MCP reference. Open it directly in any browser or upload it into AI application portals. The file is git-ignored, so regenerate it as part of release prep.

## Working with Subagents

### agent

Run a discovered agent by name with Codex:

```bash
skrills agent codex-dev                   # Run the codex-dev agent
skrills agent my-agent --dry-run          # Preview without running
skrills agent my-agent --skill-dir ~/.custom/skills  # Include custom skills
```

The agent runs as `codex exec --sandbox workspace-write "<prompt>"`: it can
write only inside the current directory, and Codex refuses to start outside
a git repository or trusted directory. Agent files can come from third-party
plugin caches, so the sandbox stays on unless you pass
`--dangerously-bypass-sandbox`, which runs Codex with
`--dangerously-bypass-approvals-and-sandbox` (no sandbox, no approvals). Use
it only for agent files you trust, in an environment that is sandboxed
already.

| Option | Purpose |
|--------|---------|
| `--skill-dir <DIR>` | Additional agent directory (repeatable) |
| `--dry-run` | Print the resolved command without running it |
| `--dangerously-bypass-sandbox` | Run Codex with no sandbox and no approvals |
| `--timeout <SECONDS>` | Kill the agent after this many seconds (default: 1800; `0` = no limit) |

On Linux and macOS a timeout also kills the tools the agent started, apart from
any that detached from it. On Windows it kills only the agent's CLI.

**Execution mode configuration (`run-subagent` MCP tool):**

The settings below apply to subagents run through the MCP server, not to
`skrills agent`. Subagent behavior comes from multiple sources (in priority order):
1. `SKRILLS_SUBAGENTS_EXECUTION_MODE` environment variable
2. `execution_mode` in `~/.claude/subagents.toml` or `~/.codex/subagents.toml`
3. Default: `cli`

When `execution_mode=api` and no backend is specified, skrills checks:
1. `SKRILLS_SUBAGENTS_DEFAULT_BACKEND` environment variable
2. `default_backend` in the config file
3. Default: `codex`

In `cli` mode, when the run names no backend, skrills picks the binary in this order:
1. `cli_binary` (or `SKRILLS_CLI_BINARY`) when it names a binary rather than `auto`
2. The configured default backend (`SKRILLS_SUBAGENTS_DEFAULT_BACKEND` or `default_backend`): `codex` or `claude`
3. The current client, detected from `SKRILLS_CLIENT` or the CLI environment, then the server binary path
4. Default: `claude`

### multi-cli-agent

Launch an agent through Claude Code or Codex, falling back to the other
when the first choice is not installed:

```bash
skrills multi-cli-agent my-agent                    # Auto-detect the backend
skrills multi-cli-agent my-agent --backend codex    # Prefer Codex
skrills multi-cli-agent my-agent --dry-run          # Print the resolved command only
```

| Option | Purpose |
|--------|---------|
| `--backend <BACKEND>` | `auto`, `claude`, or `codex` (default: `auto`) |
| `--skill-dir <DIR>` | Additional skill directory (repeatable) |
| `--dry-run` | Print the resolved command without running it |
| `--dangerously-bypass-sandbox` | Codex backend only: run with no sandbox and no approvals (refused when Claude is selected) |
| `--timeout <SECONDS>` | Kill the agent after this many seconds (default: 1800; `0` = no limit) |

Codex runs with the same sandboxed command as `skrills agent`; Claude runs
as `claude --print "<prompt>"`. On timeout the command kills the CLI it started
and its tools, as `skrills agent` does, and exits with an error naming the limit.

### sync-agents

Update the available skills list for agents:

```bash
skrills sync-agents                       # Refresh AGENTS.md
skrills sync-agents --path custom.md      # Write to different file
```

**Skill naming caveat:**

Skills are named from the `name:` field in `SKILL.md` frontmatter. Treat these names as opaque strings. They may include punctuation like `:` for namespacing (e.g., `pensive:shared`).

When comparing skills between session headers and disk, don't parse by splitting on `:`. Instead, extract the `(file: …/SKILL.md)` path or read the frontmatter directly.

## Finding and Creating Skills

### recommend

Discover skills related to one you use:

```bash
skrills recommend skill://skrills/codex/my-skill/SKILL.md
skrills recommend skill://skrills/codex/my-skill/SKILL.md --limit 5
skrills recommend skill://skrills/codex/my-skill/SKILL.md --format json
```

**Returns three types of recommendations:**
- **Dependencies**: Skills the target skill directly uses (highest priority)
- **Dependents**: Skills that use the target skill
- **Siblings**: Skills sharing common dependencies with the target

**Options:**

| Option | Purpose |
|--------|---------|
| `--skill-dir <DIR>` | Include a specific directory |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |
| `--limit <N>` | Maximum recommendations (default: 10) |
| `--include-quality` | Include quality scores (default: true) |

### recommend-skills-smart

Get context-aware recommendations combining dependencies, usage patterns, and project context:

```bash
skrills recommend-skills-smart --project-dir .
skrills recommend-skills-smart --uri skill://skrills/codex/my-skill/SKILL.md
skrills recommend-skills-smart --prompt "deployment pipeline" --include-usage false
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--uri <URI>` | Skill URI for dependency-based recommendations |
| `--prompt <TEXT>` | Text for semantic matching |
| `--project-dir <DIR>` | Project directory for context analysis |
| `--limit <N>` | Maximum recommendations (default: 10) |
| `--include-usage` | Include usage pattern analysis (default: true) |
| `--include-context` | Include project context analysis (default: true) |
| `--auto-persist` | Save analytics to cache after building |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |

### suggest-new-skills

Identify skill gaps in your collection:

```bash
skrills suggest-new-skills --project-dir .
skrills suggest-new-skills --focus-area testing
skrills suggest-new-skills --focus-area ci --focus-area deployment
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--project-dir <DIR>` | Project directory for context (default: cwd) |
| `--focus-area <AREA>` | Focus area to prioritize (repeatable) |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |

### create-skill

Create a new skill via GitHub search, LLM generation, or both:

```bash
skrills create-skill my-new-skill --description "Helps with testing"
skrills create-skill my-new-skill --description "..." --method github
skrills create-skill my-new-skill --description "..." --method llm
skrills create-skill my-new-skill --description "..." --dry-run  # Preview
skrills create-skill --template list                         # List built-in templates
skrills create-skill my-new-skill --template debugging --target codex
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--description <TEXT>` | Description of the skill. Required, except with `--template`, where it replaces the template's own |
| `--method <METHOD>` | `github`, `llm`, or `both` (default: `both`). `empirical` is accepted but not implemented. Cannot be combined with `--template` |
| `--template <NAME>` | Scaffold from a built-in template, or pass `list` to print them (no skill name needed) |
| `--target <CLI>` | With `--template`: `claude`, `codex`, `copilot`, or `cursor` (default: `claude`). Picks the default directory and the validator the output must pass |
| `--target-dir <DIR>` | Where to save (default: installed client, Claude preferred) |
| `--project-dir <DIR>` | Project directory for context. Cannot be combined with `--template` |
| `--dry-run` | Preview without writing files |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |

The built-in templates are `debugging`, `code-review`, `testing`, `documentation`, and `refactoring`. They are compiled into the binary, so `--template` makes no network or LLM call. Each run renders `name` and `description` frontmatter plus the template body, then checks the result against the target's validator before writing (Cursor has no validator of its own and is checked against all three). Without `--target-dir` the skill goes to `~/.claude/skills`, `~/.agents/skills` (Codex), `~/.copilot/skills` (or `$COPILOT_HOME/skills`), or `~/.cursor/skills`. Like the other methods, it refuses to replace an existing `SKILL.md`. An unknown template name fails and lists the valid names.

`--method empirical` is not implemented: it reads Claude Code session history, reports how many events it found, and creates no skill. Use `llm` or `both` instead.

### search-skills-github

Find existing skills on GitHub:

```bash
skrills search-skills-github "testing workflow"
skrills search-skills-github "deployment" --limit 20
```

Offline (`--offline` or `SKRILLS_OFFLINE=1`) it returns the last stored result for the same query and limit, marked `offline — using cached data` with its age. See [Offline Mode](runtime-tuning.md#offline-mode).

### resolve-dependencies

Trace skill relationships:

```bash
skrills resolve-dependencies skill://skrills/codex/my-skill/SKILL.md
skrills resolve-dependencies skill://... --direction dependents
skrills resolve-dependencies skill://... --transitive false
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--direction` | `dependencies` or `dependents` (default: `dependencies`) |
| `--transitive` | Include transitive relationships (default: true) |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |

### analyze-project-context

Extract project characteristics for recommendations:

```bash
skrills analyze-project-context --project-dir .
skrills analyze-project-context --include-git true --commit-limit 100
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--project-dir <DIR>` | Project to analyze (default: cwd) |
| `--include-git` | Include git commit keyword analysis (default: true) |
| `--commit-limit <N>` | Number of commits to scan (default: 50) |
| `--format <FORMAT>` | `text` or `json` (default: `text`) |

Returns languages, frameworks, and keywords detected in your project.

### search-skills

Fuzzy-search installed skills by name, and optionally by description:

```bash
skrills search-skills commit
skrills search-skills review --include-description --threshold 0.2 --limit 5
```

| Option | Purpose |
|--------|---------|
| `-t`, `--threshold <N>` | Similarity threshold from 0.0 to 1.0; lower returns more (default: `0.3`) |
| `-l`, `--limit <N>` | Maximum results (default: `10`) |
| `--include-description` | Also match descriptions |
| `--skill-dir <DIR>` | Search this directory instead of all discovered skills |
| `--format <FORMAT>` | `text` or `json` |

## Managing Skill Lifecycle

These commands share `--format text|json` and, where they read skills,
`--skill-dir <DIR>` to limit them to one directory.

### skill-diff

Compare one skill across Claude, Codex, Copilot, and Cursor:

```bash
skrills skill-diff commit
skrills skill-diff commit --format json -C 5
```

`-C`, `--context <N>` sets the context lines around each difference (default: `3`).

Skills under `~/.claude` are compared only with `SKRILLS_INCLUDE_CLAUDE=1`, as
in the MCP `skill-diff` tool. Without it, a note on stderr says they were left
out.

### skill-catalog

Browse every available skill:

```bash
skrills skill-catalog --search git --source codex --limit 20
```

Filters: `--search <TEXT>`, `--source claude|codex|copilot|cursor`,
and `--limit <N>` (default: `50`). `--category` is not implemented (skills carry
no category), so passing it is an error.

### skill-import

Import a skill from a local path: a `SKILL.md`, a directory holding one, or a
markdown file. URL and git sources are not supported; download or clone them
first.

```bash
skrills skill-import ./my-skill --target codex --dry-run
skrills skill-import ./my-skill --force
```

`--target` is `claude`, `codex`, `copilot`, or `cursor` (default: `claude`).
A Codex import goes to `~/.agents/skills`, where Codex loads skills.
`--force` overwrites an existing skill; `--dry-run` writes nothing. Importing a
skill from the directory it is already installed in is an error.

### Skill marketplaces

A marketplace is a `skills.toml` that organizes skills and pins each release to
a commit and a SHA-256 of its files. It is kept in a GitHub repository, or in a
folder of yours. The skills stay in their own repositories. Marketplaces work
like Claude Code's: add one by its source, then install `skill@marketplace`.
They differ in that one marketplace serves every tool skrills can write to, and
that they hold skills, not plugins. None is built in.

A listing is not a safety check. An agent follows the skills you install and
may run their scripts, so read them first.

#### The index: skills.toml

```toml
name = "team-skills"                  # what people type after the @
description = "Skills we review and use"

[owner]                               # optional; also takes email and url
name = "Platform team"

[defaults]
repo = "our-org/skills"               # for skills that name no repo

[categories.review]
description = "Reading and checking code"

[skills.code-review]
description = "Finds bugs in a diff"
category = "review"                   # one of the categories above
tags = ["rust", "python"]
path = "skills/code-review"           # its folder; "." for the whole repository

[skills.changelog]
description = "Writes release notes"
repo = "someone/changelog-skill"
path = "."
```

Only `name` is required, and each skill needs `description`, `path` and a
`repo` of its own or by default. Names, categories and tags are lowercase
letters, digits and single hyphens. A key or category that is not known is an
error, with its line.

As written above, the skills can be found and not installed: nothing says yet
which files were meant. `marketplace pin` adds that, and leaves your comments,
order and descriptions alone:

```toml
[[skills.code-review.releases]]       # oldest first
version = "1.2.0"
commit = "<full commit SHA>"
sha256 = "<hash of the files>"
```

A release never changes. To withdraw one, add `yanked = "<reason>"` to it.

#### marketplace

```bash
skrills marketplace add our-org/skills-index   # a GitHub repository
skrills marketplace add ~/my-skills            # a folder with a skills.toml
skrills marketplace list
skrills marketplace remove team-skills
skrills marketplace pin code-review --marketplace team-skills
```

`add` uses the name in the index, and refuses a name that belongs to another
source. The list is in `~/.skrills/marketplaces.toml`, which you can edit:

```toml
[marketplaces.team-skills]
source = "our-org/skills-index"       # or an absolute or ~ path
```

`remove` leaves installed skills in place. There is no `update`: the index is
read again each time, so a withdrawn release shows at once.

`pin` downloads the skill, checks it and adds a release: the newest commit of
the default branch, or `--commit <SHA>`. `--marketplace` is a marketplace you
added or a path. One on GitHub is only checked against; to change it, pin in a
checkout and open a pull request.

#### search-marketplace

```bash
skrills search-marketplace "code review"
skrills search-marketplace --category review --marketplace team-skills
skrills search-marketplace            # every skill
```

Shows skills whose name, description, category or tags have every word.
`--limit <N>` (default: `50`) and `--format text|json`.

#### install

```bash
skrills install code-review
skrills install code-review@team-skills --target codex,cursor
skrills install code-review --target windsurf       # a custom adapter
skrills install code-review --dir ./agent/skills    # any other folder
skrills install code-review --release-version 1.0.0 --dry-run
```

Lists the files, marks those an agent could run, links to the pinned source and
asks before it writes. The name must be exact, and `@marketplace` is needed
when more than one has it. The files must match the marketplace's hash and pass
validation.

`--target` is `claude` (the default), `codex`, `copilot`, `cursor`, or any tool
described by a [custom adapter](custom-adapters.md) with a `skills_dir`; name
several with commas. `--dir` takes a folder of skills instead. `--yes` skips
the question and is required without a terminal and with `--format json`;
`--dry-run` writes nothing.

Run it again to update, with the same target: it shows which files change. A
folder you edited, one that no marketplace install created, and an update that
comes from another repository or marketplace are refused; move the folder away
first. Files may not be links or larger than 1 MiB; a skill has at most 200
files and 5 MiB. Hidden files, such as `.gitignore`, are left out.

#### outdated

`skrills outdated` compares what you installed with its marketplace: an update
is available, the release was withdrawn, the skill left the marketplace or
changed its source, or the folder was edited. It changes nothing. `--format
json` for scripts. Installs are recorded in `~/.skrills/registry-installs.json`.

#### publish

```bash
git clone https://github.com/our-org/skills-index
skrills publish ./my-skill --marketplace ./skills-index
```

Adds a release of your own skill to the index in that checkout, for you to
commit and open as a pull request. The skill must be in a public GitHub
repository, committed and pushed: the files are downloaded and compared with
yours. Its folder name must be the `name` in `SKILL.md`. The version is
`--release-version`, else `version` from the frontmatter, else the short
commit. `--repo` replaces the `origin` remote, and `--dry-run` changes nothing.

#### From an MCP client

`skrills serve` offers the same work as [MCP tools](#marketplace-tools), so an
agent in any MCP client can search, preview and install.

### sync-pull

Not implemented. `skrills sync-pull` without `--source` prints the alternatives
(`install`, `skill-import`, `sync`, `sync-all`); with
`--source` it exits with an error.

### skill-deprecate

Mark a skill as deprecated:

```bash
skrills skill-deprecate old-skill --message "Merged into new-skill" --replacement new-skill
```

### skill-rollback

Revert a skill to an earlier version:

```bash
skrills skill-rollback commit                  # List available versions
skrills skill-rollback commit --version abc123 # Roll back to that version hash
```

### skill-score

Score skills on validation, completeness, and metrics:

```bash
skrills skill-score                            # Score every discovered skill
skrills skill-score commit
skrills skill-score --below-threshold 60       # Only skills scoring under 60
```

### skill-profile

Show execution statistics for one skill, or overall when no name is given:

```bash
skrills skill-profile commit --period 7
```

`--period <DAYS>` sets the window (default: `30`).

This command and `skill-usage-report` count the skill calls in the
[analytics cache](persistence.md#analytics-cache). Slash commands, and skills
Codex read through a shell, are not in it. The dashboard and `prune` count
them, so their numbers can be higher.

### skill-usage-report

Generate a usage report:

```bash
skrills skill-usage-report --period 7 --format json --output usage.json
```

`--format` is `text` or `json`; `--output` writes to a file instead of
stdout; `--period <DAYS>` defaults to `30`.

### prune

Find skills that your session history shows you have not used, and
optionally remove them. One of `--suggest` or `--apply` is required.

```bash
skrills prune --suggest
skrills prune --suggest --older-than-days 180 --format json
skrills prune --apply
```

`--suggest` lists each stale skill with the date it was last used and changes
nothing. A skill that no mined session used is listed as "never used in
mined sessions", with no date. Usage comes from the Claude and Codex session
logs: `~/.claude/projects` and `~/.codex/sessions`, or the same folders under
`CLAUDE_CONFIG_DIR` and `CODEX_HOME` when set. When they hold no skill use
at all, `prune` stops with an error instead of calling every skill stale. A
skill preloaded into a subagent, and a skill call whose result was never
recorded, count as uses.

No use is recorded for Cursor or Copilot, so their skills are never called
unused. Those with no recorded use are listed as protected and `--apply`
leaves them alone.

Cursor and Copilot also load skills from shared folders: both read
`~/.agents/skills`, and Cursor reads `~/.claude/skills` and `~/.codex/skills`
too. Skills there can still be listed and deleted. When Cursor or Copilot is
installed, each is marked `(also loaded by Cursor, Copilot)`, or
`may_be_used_by` in JSON, since it may be in use there.

`--apply` lists the same skills, asks once for confirmation, takes a snapshot
and deletes them, then names the snapshot. `skrills sync-rollback` restores
them. `--yes` skips the prompt; without `--yes` and without a terminal,
`--apply` fails before deleting anything.

The history of each CLI is checked on its own, so old Codex logs do not vouch
for Claude Code. It starts at the first record in that CLI's logs, whether or
not a skill was loaded then. When one starts later than the threshold (10 days of
logs and `--older-than-days 90`), "never used" may only mean "older than the
history", so `--apply` refuses, names the date the history starts and deletes
nothing. It also refuses when Claude Code or Codex is installed but has no
session logs, and when a log cannot be read. `--ignore-short-history` deletes
anyway and prints the warning. `--suggest` shows the same warning as a note.

In JSON, `history_starts` gives the start for `claude` and `codex`,
`no_history` lists the installed CLIs without logs, and `unread` lists each
log that could not be read with the reason.

`--older-than-days <DAYS>` sets the threshold (default: `90`). A skill is
stale when its last use is more than that many days ago, so one used exactly
`DAYS` days ago is kept. `--skill-dir` narrows the search, and `--format` is
`text` or `json` (with `--suggest` only).

The browser dashboard's Cleanup section, and `GET /api/cleanup`, suggest more
than `prune` deletes: old plugin versions with a newer one installed, copies
within one tool, and skills whose description is missing or does not parse.
Cursor and Copilot skills are never listed as unused there either.
Those are for you to judge; the dashboard never deletes.

Usage is matched to a skill by its directory name or frontmatter `name`,
ignoring case, because the session logs record skills by name and not by
path. Skills that share a name in different roots share one usage record.

Never deleted, whatever their usage: skills from the Claude plugin cache or
marketplaces (a plugin update would restore them), sync mirrors, symlinked
skill directories, and a skill directory that contains another skill. Plugin
and mirror skills are recognized by their own path too, so a `--skill-dir`
above them (such as `~/.claude/plugins`) does not expose them. They are
listed under "Stale but protected".

### pre-commit-validate

Validate skill files from a git pre-commit hook:

```bash
skrills pre-commit-validate --staged
skrills pre-commit-validate --target codex --skill-dir skills/
```

`--staged` checks only staged files. `--target` is `claude`, `codex`,
`copilot`, `all`, or `both` (default: `all`).

## Usage Analytics

### export-analytics

Write usage analytics to a file:

```bash
skrills export-analytics                         # ~/.skrills/analytics_cache.json
skrills export-analytics --output backup.json --force-rebuild
```

`--force-rebuild` rebuilds from session data even when a cache exists.

### import-analytics

Load analytics from an earlier export:

```bash
skrills import-analytics backup.json --overwrite
```

`--overwrite` replaces an existing cache file.

## Setup and Diagnostics

### doctor

Check your configuration:

```bash
skrills doctor
```

Verifies the Codex MCP registration in `~/.codex/config.toml`, where `skrills setup` writes it, and identifies problems. A legacy `~/.codex/mcp_servers.json` is inspected only when present.

With files in `~/.skrills/adapters/`, it also validates each [custom adapter](custom-adapters.md): parse errors, missing keys, name clashes, paths that leave `root`, and a `root` that does not exist (a warning). It exits non-zero when any line is marked `!`.

### setup

Configure skrills for a specific client:

```bash
skrills setup --client codex              # Configure for Codex
skrills setup --client claude             # Configure for Claude
skrills setup --client both               # Configure for Claude and Codex
skrills setup --client all                # Configure every supported client
skrills setup --reinstall                 # Reconfigure from scratch
skrills setup --uninstall                 # Remove configuration
skrills setup --universal                 # Also sync to ~/.agents/skills
```

**Options:**

| Option | Purpose |
|--------|---------|
| `--client` | `claude`, `codex`, `copilot`, `cursor`, `both` (Claude and Codex), or `all`. Prompts when omitted |
| `--bin-dir` | Override install location. A relative path is made absolute, since clients start the registered command from any directory |
| `--reinstall` / `--uninstall` / `--add` | Control lifecycle. `--reinstall` also points an existing MCP registration at the new binary. `--uninstall` without `--client` removes every configured client, confirming each unless `--yes` |
| `--yes` | Skip confirmation prompts. Also updates a registration whose binary is gone or that names a copy in another directory setup or an installer uses; any other binary is kept, with a warning |
| `--universal` | Also sync skills to `~/.agents/skills` |
| `--mirror-source` | Override source directory for mirroring (default: `~/.claude`) |
| `--include-marketplace` | With `--universal`, also copy skills from `~/.claude/plugins/marketplaces` (uninstalled plugins). Off by default; `SKRILLS_INCLUDE_MARKETPLACE` sets it too |

For Claude, `--reinstall` passes the registration to `claude mcp add-json` on
stdin, so its `env` values never appear on a command line. Claude Code refuses
that inside one of its own sessions, so run it from your own terminal. If it
fails, setup puts the previous registration back. Until then that registration
is also kept in `~/.claude.json.skrills-backup`, readable only by you; if it
cannot be put back, the error names the file and the next setup uses it.

When one client fails, setup and uninstall go on to the others, then exit
non-zero and name each failed client with its reason.

### tui

Launch the interactive terminal interface:

```bash
skrills tui
```

Asks a few yes/no questions, then mirrors Claude's skills, agents, commands,
MCP servers and preferences into Codex. `--skill-dir` is accepted but ignored.

### dashboard

Real-time terminal dashboard for skill monitoring. Requires a TTY:

```bash
skrills dashboard --skill-dir ~/.custom/skills
```

### cold-window

Run the cold-window real-time analysis surface, as a TUI, a browser
dashboard, or both:

```bash
skrills cold-window --tui
skrills cold-window --browser --port 8888
skrills cold-window --browser --demo        # Built-in demo data
```

Options include `--alert-budget <N>` (default `100000`, minimum 3),
`--research-rate <N>`, `--tick-rate-ms <MILLIS>`, `--no-adaptive`,
`--no-bell`, `--skill-dir <DIR>`, and `--plugins-dir <DIR>`. See
[Cold-Window Real-Time Analysis](cold-window.md) for the full reference.

### cert

Manage TLS certificates for HTTPS transport:

```bash
skrills cert status                       # Show certificate validity and expiry
skrills cert renew                        # Regenerate self-signed certificate
skrills cert install my.pem --key my-key.pem        # Install custom certificate
```

**Subcommands:**

| Subcommand | Purpose |
|------------|---------|
| `status` | Display certificate path, validity, issuer, and days until expiry |
| `renew` | Generate a new self-signed certificate (365-day validity). Without `--force` it does nothing while the current certificate is valid for more than 30 days, and refuses to replace one that is not self-signed (a CA-issued certificate) |
| `install` | Import certificate and key from external files |

> **Note:** Certificate management is currently CLI-only. There is no MCP tool or plugin skill for cert operations yet. Use the `skrills cert` subcommands directly from a terminal.

## MCP Tools Reference

When running as an MCP server, skrills exposes these tools to your AI assistant:

### Core Tools

| Tool | Purpose |
|------|---------|
| `validate-skills` | Check skill compatibility |
| `analyze-skills` | Token usage and dependencies |
| `skill-metrics` | Aggregate statistics (quality, tokens, dependencies) |
| `sync-all` | Sync all configurations |
| `sync-status` | Preview changes (dry run) |

### Sync Tools

| Tool | Purpose |
|------|---------|
| `sync-from-claude` | Copy Claude skills to Codex |
| `sync-skills` | Sync skills between agents |
| `sync-commands` | Sync slash commands |
| `sync-mcp-servers` | Sync MCP configurations |
| `sync-preferences` | Sync preferences |

### Intelligence Tools

| Tool | Purpose |
|------|---------|
| `recommend-skills-smart` | Smart recommendations using dependencies, usage, and context |
| `analyze-project-context` | Analyze languages, frameworks, and keywords |
| `suggest-new-skills` | Identify skill gaps based on context and usage |
| `create-skill` | Create a new skill via GitHub search, LLM, or both |
| `search-skills-github` | Search GitHub for existing `SKILL.md` files |
| `resolve-dependencies` | Resolve direct/transitive dependencies or dependents |
| `recommend-skills` | Suggest related skills based on dependency relationships |

### Marketplace Tools

These work with the [marketplaces](#skill-marketplaces) you added with
`skrills marketplace add`. No tool adds or removes one.

| Tool | Purpose |
|------|---------|
| `list-marketplaces` | The marketplaces you added, with their categories |
| `search-marketplace` | Search them by words, category or marketplace |
| `preview-skill` | A skill's files, scripts, source link and SHA-256; writes nothing |
| `install-skill` | Install or update for one or more tools; needs the SHA-256 from `preview-skill` |
| `outdated-skills` | Compare installed skills with their marketplaces |
| `publish-skill` | Add a release to a marketplace that is a folder on this machine |

The hash makes sure that what is installed is what was shown. It does not make
the agent ask you. To have Claude Code ask before each install or release, in
auto mode too, add this to `~/.claude/settings.json`:

```json
{
  "permissions": {
    "ask": [
      "mcp__skrills__install-skill",
      "mcp__skrills__publish-skill",
      "mcp__plugin_skrills_skrills__install-skill",
      "mcp__plugin_skrills_skrills__publish-skill"
    ]
  }
}
```

The first two names apply when `skrills setup` registered the server, the last
two when the plugin did. Recent versions of Codex take `approval_mode` per tool
in `config.toml`; Codex 0.77.0 ignores it without a warning.

`publish-skill` adds only releases of skills the index lists, or of its default
repository, at a commit on that repository's default branch. For anything else,
run `skrills publish`.

### Skill Tracing Tools

For debugging skill loading issues:

| Tool | Purpose |
|------|---------|
| `skill-loading-status` | Report skill roots, trace/probe install status, marker coverage |
| `enable-skill-trace` | Install trace/probe skills, optionally instrument with markers |
| `disable-skill-trace` | Remove trace/probe skill directories |
| `skill-loading-selftest` | Return probe line and expected response |

### Subagent Tools

When `subagents` feature is enabled:

| Tool | Purpose |
|------|---------|
| `list-subagents` | List available subagent specifications |
| `run-subagent` | Execute a subagent (cli or api mode) |
| `get-run-status` | Check status of a running subagent |
| `stop-run` | Stop a run this server started |

A run belongs to the server that started it. `stop-run` on a run another live
server owns returns an error naming that server's pid. When a server stops
(SIGINT, SIGTERM, SIGHUP when its terminal closes, or the client closing stdin), it kills its `claude` and
`codex` processes with everything they started and marks their runs failed.

**Note:** `run-subagent` accepts `execution_mode` (`cli` or `api`) and an optional `cli_binary` override. In `cli` mode, `backend` (`codex` or `claude`) picks the binary to run, unless `cli_binary` or `SKRILLS_CLI_BINARY` names one.

### MCP Tool Input Examples

**sync-from-claude:**
```json
{}
```

**resolve-dependencies:**
```json
{ "uri": "skill://skrills/codex/my-skill/SKILL.md", "direction": "dependencies", "transitive": true }
```

### Smart Recommendation Workflows

**Project-aware recommendations:**
1. `analyze-project-context` → `recommend-skills-smart` → `suggest-new-skills`

**GitHub-assisted skill creation:**
1. `search-skills-github` → `create-skill` (use `dry_run: true` to preview)

## Skill Loading Validation

Use trace/probe tools when you need a deterministic signal that skills are loading in the current Claude Code or Codex session.

**Workflow:**

1. Call `enable-skill-trace` (use `dry_run: true` to preview). This installs two debug skills and can instrument skill files by appending `<!-- skrills-skill-id: ... -->` markers (with optional backups).

2. Restart the session if the client does not hot-reload skills.

3. Call `skill-loading-selftest` and send the returned `probe_line`. Expect `SKRILLS_PROBE_OK:<token>`.

4. With tracing enabled and markers present, each assistant response should end with `SKRILLS_SKILLS_LOADED: [...]` and `SKRILLS_SKILLS_USED: [...]`.

Use `skill-loading-status` to confirm which roots were scanned and whether markers are present. Use `disable-skill-trace` to remove debug skills when finished. Its `warnings` name skills it could not read, which may still hold markers.

## Common Workflows

### Validate skills before committing

```bash
skrills validate --target both --errors-only
```

### Find and optimize large skills

```bash
skrills analyze --min-tokens 2000 --suggestions
```

### Set up a new machine

```bash
# Install
curl -LsSf https://raw.githubusercontent.com/athola/skrills/HEAD/scripts/install.sh | sh

# Verify
skrills doctor

# Sync from your main setup
skrills sync-all --from claude
```

### Debug skill loading

These are MCP tools, not CLI subcommands. Ask the assistant to call them
from a Claude Code or Codex session connected to `skrills serve`:

1. Call `skill-loading-status` to check which roots were scanned.
2. Call `enable-skill-trace` to install the trace and probe skills.
3. Restart the session, then call `skill-loading-selftest`.

### CI-friendly validation

```bash
skrills validate --target codex --format json --errors-only
```
