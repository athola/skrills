# ADR 0011: Community Skill Registry

- Status: Accepted
- Date: 2026-12-30

## Context

Skrills finds, checks and syncs skills but had no way to share one
(issue #206). A skill is text an agent obeys, often with scripts it may run. Public
skill collections already hold malicious ones, and static scanners miss many
of them, so a registry must not suggest that a listed skill is safe.

## Decision

A registry is a GitHub repository with an `index.json`. The skills stay in
their authors' repositories.

- **The index pins.** Each release names a full commit SHA and a SHA-256 over
  the skill's files. The hash is needed as well as the commit, because GitHub
  serves commits of a fork under the parent repository's name.
- **A name keeps its source.** Repository and folder belong to the skill, not
  to a release, so an update cannot come from somewhere else. A release never
  changes; a bad one gets a `yanked` reason.
- **Names are exact.** `install` suggests no near match, and names are
  lowercase ASCII, so a look-alike cannot be offered or registered by case or
  script.
- **A person decides.** `install` lists every file, marks scripts, links to
  the pinned source and asks. The commands are not MCP tools, so no
  connected agent is offered one. An agent with a shell can still pass `--yes`. Nothing updates by itself; `outdated` reports.
- **Nobody's work is replaced.** A folder that was edited, or that no registry
  install created, is refused. There is no option to override that.
- **Publishing is a pull request.** `publish` checks the skill against what
  GitHub serves and edits a local checkout of the index. It pushes nothing.

No registry is built in. `--registry` or `SKRILLS_REGISTRY` names one.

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

## Consequences

- Whoever owns the index reviews each release, and must read the files at the
  pinned commit rather than on a branch.
- An index that breaks a rule is refused whole, so its repository should check
  it before merging.
- Ratings, download counts, the dashboard and `recommend-skills-smart` do not
  use the registry yet.

## Metadata

- Related: `crates/intelligence/src/registry/`,
  `crates/cli/src/commands/registry/`, book/src/cli.md
