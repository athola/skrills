# Security Considerations

This chapter summarizes security guidance from [`docs/security.md`](https://github.com/athola/skrills/blob/master/docs/security.md) and [`docs/threat-model.md`](https://github.com/athola/skrills/blob/master/docs/threat-model.md) into an actionable playbook. It explains assets to protect, common attack methods, and critical configurations for a secure `skrills` deployment.

## Assets Protected

- **High-Value Data**: Includes sensitive information like user prompts, configuration files, and skill content.
- **Availability Assets**: Core components vital for service continuity, including the MCP server process, the cache system, and filesystem skill roots.

## Threat Model

Key Attackers:
- **Malicious Skills**: Untrusted `SKILL.md` content used to inject harmful instructions into prompts.
- **Supply-Chain Compromises**: Vulnerabilities in compromised dependencies.
- **Local Attackers**: Users with filesystem access who try to tamper with skill files or configuration.

Primary Mitigations:
- MCP clients name skills by URI, looked up in the list of discovered skills, so they cannot pass a file path to read.
- Fixed limits: 4 MiB per MCP request body over HTTP and 64 live HTTP sessions. No flag sets a maximum skill size.
- Over HTTP, an optional bearer token (`SKRILLS_AUTH_TOKEN`), optional TLS, and a `Host` allow-list. Authentication and TLS are off until you configure them.
- Future skill signing and allowlisting to reduce the skill injection attack surface.

## Production Checklist

1. **Operate as an unprivileged service account** and configure strict file permissions (`chmod 600`) for sensitive configuration files.
2. **Collect the server's stderr log** and review it regularly. A wrong or malformed token is logged as a warning. A request with no token is logged at `debug`, because the dashboard page sends one before it prompts: `RUST_LOG=info,skrills::http::auth=debug`.
3. **Restrict skill sources**: Only load skills from trusted directories.
4. **Monitor skill content**: Review skill files for suspicious content before use.

## Secrets Management

- Store secrets securely in environment variables or integrate with a dedicated secrets manager. Never commit them to version control.
- Do not write a secret into a hook command or an MCP server's arguments. The dashboard, `skrills doctor` and the sync diff hide what looks like one, but a short, word-like secret under a harmless name (`FOO=hunter2`) cannot be told from any other value and is shown.
- Apply `chmod 600` permissions to configuration files containing sensitive data.
- Plan for regular credential rotations where applicable.

## Deployment Patterns

- **Stdio/Local Mode**: Relies on process isolation and filesystem permissions. Store secrets in environment files, not directly within manifests.
- **Claude Code Integration**: The hook-based integration inherits Claude Code's security model. Verify Claude Code itself is properly configured.

## Future Security Enhancements

- **Tamper-Evident Audit Logs**: Tamper-evident audit log channel for skill loading events.
- **Skill Signing/Allowlisting**: Skill signing and allowlisting to harden the supply chain for `SKILL.md` content.
