# Release Artifacts and Distribution

This document provides an overview of the release and distribution process for the `skrills` project.

## Build Targets

`skrills` is built to support the following target architectures:

- `x86_64-unknown-linux-gnu`
- `aarch64-unknown-linux-gnu`
- `x86_64-apple-darwin`
- `aarch64-apple-darwin`
- `x86_64-pc-windows-msvc`
- `aarch64-pc-windows-msvc`

## Asset Naming Convention

Release assets are named `skrills-<target>.tar.gz`, or `skrills-<target>.zip` for Windows. Each has a `skrills-<target>.sha256` checksum beside it. The executable binary is at the root of the archive and is named `skrills` (or `skrills.exe` for Windows builds).

## Installers

The provided `curl` (for macOS/Linux) and `PowerShell` (for Windows) installation scripts select the release asset by querying the GitHub API, verify its checksum, and run `skrills setup` to register the MCP server. They stop with an error on a platform that has no release asset. The default GitHub repository is `athola/skrills`, but this can be overridden by setting the `SKRILLS_GH_REPO` environment variable.

## Continuous Integration (CI)

GitHub Actions are configured to build and upload release assets when `v*` tags are pushed. `release.yml` first checks that the tag matches the `skrills` crate version, so a mistagged commit creates no release. At the same time, the `mdBook` documentation is automatically deployed to GitHub Pages in the CI pipeline.

### crates.io Publishing
- `publish-crates.yml` publishes the crates. `release.yml` calls it after a tag's GitHub release is published.
- `scripts/publish_crates.sh` publishes every crate in dependency order and skips versions crates.io already has. `scripts/verify_publish_order.sh` checks that order against the workspace manifests.
- Before uploading, the workflow checks that `CARGO_REGISTRY_TOKEN` is set and that the tag matches the `skrills` crate version. It then runs `cargo package --workspace`, which builds every publishable crate against its unpublished siblings.
- Pull requests that change Cargo manifests, the publish scripts or these workflows run the same packaging check in `publish-dry-run.yml`.

#### Publishing an existing tag

If a tag's crates.io step failed, re-running that run uses the tag's own broken workflow. Start `publish-crates.yml` by hand instead (Actions, "Publish crates.io packages", Run workflow) with the tag, for example `v0.9.1`. It checks out the tag and runs that tag's publish script.

Publish tags oldest first. Runs wait for each other in start order (the workflow's concurrency group uses `queue: max`). The v0.9.0 publish script detects published versions with `cargo search`, which only shows the newest version. Start v0.9.1 only after v0.9.0 succeeded. If v0.9.0 fails and v0.9.1 publishes first, a v0.9.0 retry fails on "already exists".

## Documentation

- **Rust Documentation**: Run `make docs` to generate and view the `cargo doc` documentation.
- **Project Book**: Run `make book` to build and open the `mdBook` documentation. For live reloading during development, use `make book-serve`.

## Build Features

- The `watch` feature, which provides filesystem watching, is enabled by default.
- For minimal builds, run `cargo build` with the `--no-default-features` flag or use `make build-min`.
