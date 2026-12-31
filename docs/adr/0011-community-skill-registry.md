# ADR 0011: Skill Marketplaces

- Status: Accepted
- Date: 2026-12-30

## Context

Skrills finds, checks and syncs skills but had no way to share one
(issue #206). A skill is text an agent obeys, often with scripts it may run. Public
skill collections already hold malicious ones, and static scanners miss many
of them, so a marketplace must not suggest that a listed skill is safe.

Claude Code has plugin marketplaces: a `marketplace.json` that a user adds by
source and installs from as `plugin@marketplace`. They hold plugins, for one
tool, and pinning is optional.

## Decision

A marketplace is a `skills.toml`, in a GitHub repository or a local folder. The
skills stay in their authors' repositories.

- **The index is written by hand.** It is TOML, with categories, tags, a
  default repository and comments. Commands add releases in place and leave
  the rest of the file as it was. An unknown key is an error, so a typo is
  noticed.
- **The index pins.** Each release names a full commit SHA and a SHA-256 over
  the skill's files. The hash is needed as well as the commit, because GitHub
  serves commits of a fork under the parent repository's name. A skill with no
  release is listed and not installable; nothing falls back to a branch.
- **The user chooses marketplaces.** They are added under the name in their
  index, and a name does not move to another source by itself. None is built
  in. An install remembers the source as well as the name.
- **A name keeps its source.** Repository and folder belong to the skill, not
  to a release, so an update cannot come from somewhere else. A release never
  changes; a bad one gets a `yanked` reason.
- **Names are exact.** `install` suggests no near match, and names are
  lowercase ASCII, so a look-alike cannot be offered or registered by case or
  script. A bare name that two marketplaces have is an error.
- **Any tool is a target.** Installs go to a built-in tool, to one described by
  a custom adapter, or to a folder.
- **A person decides.** `install` lists every file, marks scripts, links to
  the pinned source and asks. Nothing updates by itself; `outdated` reports.
- **Nobody's work is replaced.** A folder that was edited, or that no
  marketplace install created, is refused. There is no option to override that.
- **Publishing is a pull request.** `publish` checks the skill against what
  GitHub serves and edits a local checkout of the index. It pushes nothing.

## MCP

An MCP server makes marketplaces work from any client, so the commands are
tools as well: `list-marketplaces`, `search-marketplace`, `preview-skill`,
`install-skill`, `outdated-skills` and `publish-skill`. Both call
`skrills-marketplace`. The caller is an agent that may be following text
someone else wrote, so the tools do less than the commands:

- **No tool adds a marketplace.** Whose skills to trust is the user's choice,
  and a description or a web page could otherwise make it.
- **`install-skill` needs the SHA-256 that `preview-skill` gave.** This ties
  what is written to what was shown. It is not consent: an agent can call both
  without asking. Asking is up to the client, and the tools are annotated as
  reading or writing so that it can. The hash covers the files, not the
  targets.
- **Targets are tool names.** A client cannot name a folder to write to.
- **`publish-skill` writes only to a local index the user added**, and
  `[serve] project_roots` limits the folder it reads. The index has to list
  the skill already, or have its repository as the default, and the commit has
  to be on that repository's default branch, because GitHub serves a fork's
  commits too. Otherwise an agent could list any skill and then install it. A new release of such a skill is
  still written without a person seeing it, unless the client asks.

Asking through MCP elicitation was left out. Not every client supports it, and
one that does not would need a second way to install.

## Differences from Claude Code marketplaces

- `remove` keeps installed skills, which may have been edited since.
- There is no `update`. Indexes are read when needed and not cached, so a
  withdrawal is seen at once.
- `marketplace.json` is not read. Its entries are plugins, which carry hooks
  and servers as well as skills, and need no pin.

## Alternatives Considered

1. Push to the index from `publish` with the user's token.
   - Rejected because it needs write access to the index and skips review.
2. Download the repository archive.
   - Rejected because it unpacks a whole repository to use one folder, with
     the path and link handling that brings.
3. Scan skills and show a verdict.
   - Rejected because a clean result would be read as approval.
4. Signatures.
   - Deferred. The hash already ties an install to the reviewed files;
     signing would add who wrote them.
5. A JSON index.
   - Rejected because people organize the index by hand, and JSON has no
     comments.

## Consequences

- Whoever owns the index reviews each release, and must read the files at the
  pinned commit rather than on a branch.
- An index that breaks a rule is refused whole, so its repository should check
  it before merging.
- Ratings, download counts, the dashboard and `recommend-skills-smart` do not
  use marketplaces yet.

## Metadata

- Related: `crates/intelligence/src/registry/`, `crates/marketplace/`,
  `crates/server/src/app/marketplace.rs`, book/src/cli.md
