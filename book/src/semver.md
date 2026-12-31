# Public API and SemVer Policy

This project is currently in its `0.x` release series. During this phase of rapid iteration, API evolution follows the principles in [Rust RFC 1105](https://rust-lang.github.io/rfcs/1105-api-evolution.html).

- **Documented Public API**: The documented surface is the `run` entrypoint of the `skrills` crate and the items `skrills-server` re-exports at its root. All other components are internal and may change without notice.
- **Best-Effort Compatibility**: While we try to avoid introducing breaking changes to the documented public API, the interface is still evolving. New fields may be added, or existing behaviors adjusted, as the API stabilizes. All such breaking changes, should they occur, will be documented in [`docs/CHANGELOG.md`](https://github.com/athola/skrills/blob/master/docs/CHANGELOG.md).
- **Feature Gates**: The `watch` feature, which provides filesystem watching, is optional. It can be disabled for minimal builds to reduce binary size. The `subagents` feature enables multi-agent coordination capabilities.
- **Tooling Guardrails**: CI compares the public API of `skrills-server` with `master` and reports a difference as a warning on the run. It does not fail the build, so read the output. [`CONTRIBUTING.md`](https://github.com/athola/skrills/blob/master/CONTRIBUTING.md) has the command to run it locally.

Until 1.0 is released, we strongly recommend pinning dependencies to an exact minor release. Always review the changelog for migration notes about releases that might affect the public API.
