---
maturity: growing
type: lessons
updated: 2026-12-29
---

# Lessons Learned

Insights, failed approaches, rework, and blockers, captured blamelessly
so the team replicates what worked and avoids what did not.

## Active index

| ID | Status | Title | Date |
|----|--------|-------|------|
| LL-001 | open | Status bar content was invisible in the live TUI (Borders::TOP at height 1) | 2026-06-10 |
| LL-002 | open | Spec FR-7.1 asserted 'repaints only on events' without reading the event loop | 2026-06-10 |
| LL-005 | open | Parallel fix agents started from master, and a stacked patch landed in the wrong commit | 2026-11-24 |
| LL-006 | open | A redactor that guessed where a secret ends kept leaking | 2026-12-29 |

## Lessons

## LL-001: Status bar content was invisible in the live TUI (Borders::TOP at height 1)

- Status: open
- Date: 2026-06-10
- Phase: execute
- Category: testing
- Owner: -
- Links: -
<!-- key: b4e6a54469f6 -->

### What happened

While wiring the contextual hint bar (T7), a buffer-level probe showed the 1-row status bar rendered only ' Status ───' - the Borders::TOP block consumed the single row, hiding the tick/token/alert content the bar exists to show.

### What did not work

Existing tests asserted via StatusBar::render_to_string (string building) and never inspected the rendered buffer at the live 1-row height, so the bug shipped invisible to the suite.

### Root cause

Tests validated the data path, not the pixel path; the only buffer-level render test used a 3-row area where the border plus content both fit.

### Recommendation / action item

Status bar now renders borderless content directly (committed in Sprint 2); new tests assert against the actual bottom row of the composed frame. Pattern to keep: every 'renders X' claim needs at least one buffer assertion at the widget's real production geometry.

## LL-002: Spec FR-7.1 asserted 'repaints only on events' without reading the event loop

- Status: open
- Date: 2026-06-10
- Phase: execute
- Category: process
- Owner: -
- Links: -
<!-- key: 7765799fd7db -->

### What happened

The specification claimed event-driven-only repaints were 'already true'; the event loop has had a deliberate 250ms repaint floor (status-bar quota/clock freshness) since the cold-window TUI landed.

### What did not work

Writing an invariant into the spec from the mission brief's assumption instead of from the code.

### Root cause

Specify phase summarized module doc comments and skipped the run loop body where the tokio interval lives.

### Recommendation / action item

The repaint-floor invariant was corrected against the code (ratatui buffer diffing makes idle-floor repaints zero-write) and now lives in book/src/cold-window.md under "Design model and research basis". Rule going forward: every 'already true' claim gets a code citation (file:line) before it is written down.

## LL-003: The local gate built one feature set, so three blocking review findings passed `make precommit`

- Status: open
- Date: 2026-09-21
- Phase: review
- Category: testing
- Owner: -
- Links: PR #232, commit 8f84757

### What happened

`make lint`, `make test` and `make build` all ran with `--all-features`. An import used only behind `#[cfg(feature = "watch")]`, a default feature list that had lost `dashboard` and `watch` in the crate split, and a helper gated on `http-transport` but called from ungated code all passed the hook four times and turned six CI jobs red.

### What went well / where we got lucky

The review reproduced each finding against the built binary before posting, so the fix was mechanical once the gate was widened.

### What did not work

Trusting a single feature configuration as the definition of "compiles". A warning that exists only under default features cannot fail an all-features build, and the release binaries use default features.

### Root cause

The cfgs moved between crates in the CLI split, but the feature lists and the gate did not move with them. Nothing compared the set of features the gate built against the set the release built.

### Recommendation / action item

- Action: `make lint` and the CI clippy step run three passes (all, default, none). Keep them in sync with the release build's feature set. -- Owner: - -- Due: done in 8f84757 -- Status: done
- Action: when a cfg moves crates, grep the destination crate's `default` list in the same change. -- Owner: - -- Due: - -- Status: open

## LL-004: A dogfood test sourced a shell slice that reached the installer's main body

- Status: open
- Date: 2026-09-21
- Phase: review
- Category: testing
- Owner: -
- Links: PR #232, commit d9b1f9b

### What happened

`scripts/dogfood-contracts.sh` cut a function slice out of `install.sh` with `sed -n '/^fail()/,/^# --- main/p'`. Writing the regression test for a renamed end marker, before the guard existed, ran the slice: it downloaded a release into `~/.skrills/bin` on the developer machine and started `skrills setup`.

### What went well / where we got lucky

`setup --yes` refused without `--client`, so nothing beyond the binary was written, and the test now pins `SKRILLS_BIN_DIR` at a throwaway path.

### What did not work

Sourcing text cut by a pattern whose end may not match. `sed` prints to end of file when the end pattern is absent.

### Root cause

The guard checked that a function was defined after sourcing, which is true whether or not the slice also ran the installer. The check ran after the harm.

### Recommendation / action item

- Action: assert both markers exist and reject a slice that still contains a download call, before sourcing. -- Owner: - -- Due: done in d9b1f9b -- Status: done
- Action: any test that sources generated shell sets `HOME` and every install path to a temp dir first. -- Owner: - -- Due: - -- Status: open

## LL-005: Parallel fix agents started from master, and a stacked patch landed in the wrong commit

- Status: open
- Date: 2026-11-24
- Phase: review
- Category: process
- Owner: -
- Links: PR #244; commits 982df62, 32bc17a, 8544e53, 1223536
<!-- key: 2c1e5fe66081 -->

### What happened

Fixing the #244 review ran four agents in isolated worktrees, one per file group, then applied their patches to the branch and committed one group at a time. All four worktrees were created at master (fa7f724) instead of the branch head (90fbe64). The commit loop staged each patch with `git apply --cached`. Group C failed on `docs/CHANGELOG.md` lines that group B had changed; the loop carried on, and `git add -A` folded C into commit D.

### What went well / where we got lucky

Each agent noticed the wrong base and reset to 90fbe64 before editing. Applying the patches to the working tree with `--3way` caught the one real conflict. The misfiled commit was found before push, so D was undone and recommitted as C then D.

### What did not work

The briefs named the branch but not the base SHA. In the commit loop, a failed `git apply` did not stop the chain, and plain `--cached` has no three-way fallback. The split cost a second pair of 15-minute hook runs.

### Root cause

Worktree isolation creates worktrees from the default branch, not the session HEAD. Patches harvested against one base were stacked in the index without the three-way merge used for the working tree.

### Recommendation / action item

Put the expected base SHA and a reset instruction in every worktree-agent brief. Stage stacked patches with `git apply --cached --3way`, stop the loop when an apply fails, and check each commit's `--stat` against its patch before pushing.

## LL-006: A redactor that guessed where a secret ends kept leaking

- Status: open
- Date: 2026-12-29
- Phase: review
- Category: technology
- Owner: -
- Links: PR #261; commits 5b07d79, 996c300, cf7bed3
<!-- key: cb314e45fca1 -->

### What happened

The dashboard hides secrets in hook commands. Three times, a review found forms that still leaked and the fix handled only those. On the last round 19 of 21 test commands leaked. A second, separate gap had the same shape. Paths such as `\\server\share` were refused by looking for two leading separators, and Windows also accepts `\??\UNC\server\share`.

### What went well / where we got lucky

The tests are tables of real commands, so each new form cost one line. No release shipped the version that showed two forms the older code had hidden.

### What did not work

Splitting the command into words and then guessing where the secret ends. The split loses quotes, `$(...)`, heredocs and continued lines, so there was always another case. The path rule was tested on Linux only, where none of these forms reach a server.

### Root cause

Both rules listed what to refuse and let everything else through, so a form nobody thought of was shown or followed.

### Recommendation / action item

- Action: when a display rule cannot tell where a secret ends, stop there. A command is now cut at its first secret. -- Owner: - -- Due: done in cf7bed3 -- Status: done
- Action: test a rule about Windows behaviour on Windows, with a check that the test can fail. `scripts/test-network-paths.ps1` runs in CI. -- Owner: - -- Due: done in PR #261 -- Status: done
- Action: on the second leak of the same kind, change the approach before adding a third special case. -- Owner: - -- Due: - -- Status: open

## Archive

Superseded or deprecated entries sink here; nothing is deleted (git keeps history).

<!-- ENTRY TEMPLATE -- copy a block into the Lessons section above the Archive
heading, assign the next LL-NNN id, and fill it in. The journal_append helper
does this automatically; this block is the fallback for hand-editing.

## LL-NNN: <short lesson title>

- Status: open
- Date: YYYY-MM-DD
- Phase: execute | review
- Category: process | technology | requirements | testing | communication
- Owner: <who carries the follow-up>
- Links: <PR/commit/issue>, <related TR-NNN>

### What happened

<blameless, factual: the situation/activity>

### What went well / where we got lucky

<successes worth replicating>

### What did not work

<the gap or failure>

### Root cause

<5 Whys / contributing factors>

### Recommendation / action item

- Action: <specific change> -- Owner: <name> -- Due: <date> -- Status: <...>
-->
