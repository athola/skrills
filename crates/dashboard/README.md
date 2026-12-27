# skrills-dashboard

Terminal dashboard for skrills skill visualization and metrics.

## Features

- Real-time skill invocation metrics
- Validation status overview
- Sync operation tracking
- MCP server panel showing discovered servers, transport type, and tool filters (`allowed_tools`/`disabled_tools`)
- TUI built with Ratatui for terminal rendering

## Public Modules

The `app` and `ui` modules are re-exported as `pub` for embedding in custom tooling:

- `app`: `App` state machine and `Dashboard` entry point
- `ui`: Ratatui rendering functions

## Usage

Access via the `skrills` CLI:

```bash
skrills dashboard
```

The browser dashboard is part of `skrills-server`: run `skrills serve --http 127.0.0.1:3000 --open`.

Or embed as a library:

```rust
use skrills_dashboard::Dashboard;

// Skill directories to scan; empty means the default ones.
let dashboard = Dashboard::new(vec![])?;
dashboard.run().await?;
```

## License

MIT
