# Audit Logging

`skrills` has no audit log. It writes ordinary diagnostic logs through the `tracing` crate, and this page says which of those lines matter for security and what is missing.

## What Is Logged Today

Logs go to stderr as text. stdout carries command output and, in stdio mode, the MCP stream. The default level is `info`; `RUST_LOG` changes it.

`skrills serve --http` logs these security events:

| Event | Target | Level |
|-------|--------|-------|
| Startup: bind address, protocol, whether auth is on, CORS and allowed hosts | `skrills::http` | `info` |
| Bearer token wrong, or the `Authorization` header malformed | `skrills::http::auth` | `warn` |
| No `Authorization` header | `skrills::http::auth` | `debug` |
| Bearer token accepted | `skrills::http::auth` | `debug` |
| Request refused for its `Host` header | `skrills::http::host` | `warn` |
| New MCP session refused at the session limit | `skrills::http` | `warn` |

Authentication lines carry the request path and request ID, never the token. They do not record the client's address. A request without a token stays at `debug` because the dashboard page sends one before it asks for the token. To log those requests and accepted tokens as well:

```bash
RUST_LOG=info,skrills::http::auth=debug skrills serve --http 127.0.0.1:3000 2>> skrills.log
```

`skrills` does not rotate or expire logs. Use the service manager or a tool such as `logrotate`.

## What Is Not Implemented

- A separate audit log, its own settings, or a retention period.
- JSON, CEF, LEEF or syslog output. A log shipper has to parse the text lines.
- mTLS, and so any client-certificate events.
- Records of configuration changes, skill access or authorization decisions.
- Signed or tamper-evident logs.

## Alerting

A log pipeline can alert on:

| Alert | Condition |
|-------|-----------|
| Repeated authentication failures | Many `Auth failed` lines in a short time. At the default level these are wrong or malformed tokens only |
| Possible DNS rebinding | `Refused a Host outside the allow-list` |
| Unexpected restarts | Repeated `Starting MCP server` lines |

`skrills cert status` shows when the HTTPS certificate expires.

## Compliance

These logs are not enough on their own for SOC 2 or similar audits: accepted tokens are not logged by default, no line names an actor, and the file can be edited by whoever owns the file. If you need an audit trail, put the server behind a proxy that authenticates users and keeps its own access log.

Request paths in the logs can include skill names. Files that hold prompt text are listed under [Data Protection](security.md#data-protection).

## Related Documents

- [Security Overview](security.md)
- [Threat Model](threat-model.md)
- [OWASP Logging Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Logging_Cheat_Sheet.html)
