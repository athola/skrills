# Security

## Overview

This document outlines key security considerations, features, and best practices for `skrills` deployments. For more in-depth information on specific topics, please refer to the linked documents.

---

## Index

### Core Security Documents

1. **[Threat Model](threat-model.md)**
- Detailed threat analysis.
- Attack vectors and mitigations.
- Deployment security considerations.
- Risk assessment framework.

2. **Secrets Management** (TODO: create docs/secrets-management.md)
- Guidelines for API key generation and rotation.
- Best practices for TLS certificate management.
- Recommendations for secure secrets storage.
- Integration strategies with systems like Vault and AWS Secrets Manager.

3. **TLS** (see [Network Security](#network-security))
- HTTPS for `skrills serve --http` with your certificate or a generated one.
- rustls defaults: TLS 1.3 and TLS 1.2 are both accepted.

4. **MCP Dependency Hygiene** (see [MCP Dependency Strategy in `process-guidelines.md`](process-guidelines.md#mcp-dependency-strategy))
- Management of `rmcp` within the workspace using scoped feature sets.
- `pastey` is a transitive replacement for `paste` (via `rmcp` v0.10.0+), replacing the unmaintained `paste` crate.
- Prompt updates to `rmcp` upon security advisories; direct `pastey` pins or `rmcp` forks should be avoided unless absolutely necessary due to lack of maintenance.

5. **Rate Limiting** (TODO: create docs/rate-limiting.md)
- Outlines planned rate limiting capabilities.
- Details configuration options and the implementation roadmap.
- Describes strategies for Denial-of-Service (DoS) protection.

6. **[Audit Logging](audit-logging.md)**
- What the server logs about authentication and refused hosts today.
- What is missing before those logs count as an audit trail.

---

## Quick Start Security Checklist

### Development Environment
- [ ] Do not commit secrets to version control systems.
- [ ] Use environment variables for all API keys.
- [ ] Review staged changes for secrets. The repository's pre-commit hook runs `make precommit`, which does not scan for them.
- [ ] Use TLS even in development environments; self-signed certificates are acceptable for this purpose.
- [ ] Verify `.gitignore` configuration to ensure sensitive files are excluded.

```bash
# Check for leaked secrets
git log -p | grep -E "sk_live_|BEGIN PRIVATE KEY"

# Install the pre-commit hook (format, lint and test checks)
make hooks
```

---

### Production Deployment

#### Mandatory Requirements
- [ ] **Serve HTTPS** (`--tls-cert` and `--tls-key`) for any network-exposed deployment. To refuse TLS 1.2, terminate TLS in a proxy that does; `skrills` has no setting for it.
- [ ] **Set a bearer token** (`SKRILLS_AUTH_TOKEN`) with 256 or more bits of entropy, for example from `openssl rand -hex 32`. Without one, HTTP requests are not authenticated.
- [ ] **Secure file permissions** appropriately.
- [ ] **Operate with a dedicated service account** (avoiding root privileges).

#### Recommended
- [ ] Collect the server's stderr log and rotate it; see [Audit Logging](audit-logging.md).
- [ ] Implement monitoring and alerting systems.
- [ ] Establish a regular secrets rotation schedule.
- [ ] Apply network segmentation through firewall rules.
- [ ] Conduct routine security updates.

```bash
# Example systemd service
cat > /etc/systemd/system/skrills.service <<EOF
[Service]
Type=exec
User=skrills
Group=skrills
EnvironmentFile=/etc/skrills/secrets.env
ExecStart=/usr/local/bin/skrills serve --http 127.0.0.1:3000
Restart=on-failure

# Security hardening
NoNewPrivileges=true
PrivateTmp=true
ProtectSystem=strict
ProtectHome=true
ReadWritePaths=/var/lib/skrills

[Install]
WantedBy=multi-user.target
EOF
```

---

## Security Features

### Current Implementation

#### Authentication & Authorization
In local deployments using standard I/O (stdio) mode, security relies on process isolation and filesystem permissions, since the MCP server runs with the invoking user's privileges.
Over HTTP, authentication is off until you set a bearer token with `SKRILLS_AUTH_TOKEN`, `auth_token` under `[serve]` in `~/.skrills/config.toml`, or `--auth-token`. Prefer the first two: a token on the command line is visible to other users through `ps`. With a token set:

- Requests to the MCP endpoint and the REST API need `Authorization: Bearer <token>`; others get 401. The comparison is constant-time.
- The dashboard page (`/`) and its files under `/static/` load without the token. They hold no data, and the page sends the token on each API call.
- An empty token is a startup error.

Without a token, `/api/mcp-servers` answers 403 and every other route is open to whoever can reach the port.

There is one shared token: no users, scopes, expiry or lockout after failed attempts. The server does not support mTLS and does not ask for client certificates.

#### Network Security
`--tls-cert` with `--tls-key`, or `--tls-auto` for a self-signed development certificate, serves HTTPS through rustls with its default settings: TLS 1.3 and TLS 1.2, with AES-GCM and ChaCha20-Poly1305 cipher suites that provide forward secrecy. Without those flags the server speaks plain HTTP. Outbound HTTPS requests verify the peer's certificate.

Every route, the MCP endpoint as well as the dashboard and the REST API, checks the inbound `Host` header and answers 403 unless it names `localhost`, `127.0.0.1`, `::1`, or a host the operator added. This closes DNS rebinding (RUSTSEC-2026-0189): a page on an attacker's domain that resolves to the loopback address still sends its own name in `Host`, and CORS does not stop it. Hosts added with `--allowed-hosts`, `SKRILLS_ALLOWED_HOSTS`, or `allowed_hosts` under `[serve]` extend the loopback set and never replace it. Clients addressing the server by any other name, which is the usual case once it is bound to a non-loopback address, are refused until that name is listed. Each entry is a bare authority such as `skrills.internal` or `skrills.internal:8080`; an entry carrying a scheme fails startup rather than silently matching nothing. An entry without a port accepts any port.

Naming CORS origins also switches on `Origin` validation for the MCP endpoint, so a browser request carrying an origin outside the list is refused. `--cors-origins '*'` leaves that check off and is warned about at startup, with or without a bearer token.

#### Input Validation
- **Skill reads**: a client names a skill by its `skill://` URI, which is looked up in the list of discovered skills. A URI that is not in the list is refused, so a client cannot pass a file path to read.
- **Skill writes**: the MCP `create-skill` tool refuses names containing `..` and a `target_dir` outside the writable skill roots.
- **Tool arguments**: each tool reads the arguments it knows. The server does not validate a call against the published JSON schema.
- **Sizes**: MCP request bodies over HTTP are limited to 4 MiB and live HTTP sessions to 64. Discovery reads only the first 64 KiB of a skill file larger than 1 MiB. These limits are fixed, and reading or validating a skill loads the whole file.

#### Data Protection
Subagent runs are saved with their prompt and output in `~/.codex/subagents/runs.json`. When analytics are persisted, `~/.skrills/analytics_cache.json` holds text from the Claude and Codex command history and keywords from prompts. Both files are readable only by their owner on Unix. The other files `skrills` keeps are listed in [Persistence](../book/src/persistence.md).

---

### Planned Enhancements

#### Rate Limiting
- Token bucket algorithm.
- Per-client limits.
- Per-operation costs.
- Global concurrent limits.

**Status**: Design phase is complete, with implementation scheduled.

**See**: Rate Limiting (TODO: create docs/rate-limiting.md)

---

#### Enhanced Audit Logging
- Structured records of authentication failures and configuration changes.
- Tamper-evident logging.

**Status**: Not implemented. The server writes ordinary `tracing` logs to stderr.

**See**: [Audit Logging](audit-logging.md)

---

#### Skill Signing & Verification
- Cryptographic signatures for skills.
- Publisher verification and trust framework.
- Revocation mechanism.

**Status**: Currently in the design phase.

---

## Security Model

### Trust Boundaries
The primary trust boundaries lie between the user account (trusted), the Skrills process running as that user, and the skill files they control. Communication channels like standard I/O or the network, as well as the MCP clients themselves (especially remote ones), are treated as untrusted boundaries.

### Security Assumptions
We assume the user account, the `skrills` process, and local skill files are trusted entities. Conversely, we treat all network traffic and external skill content as untrusted, requiring strict validation.

### Defense Strategy
We apply rigorous input validation at all trust boundaries and strict path sanitization for filesystem access. HTTP traffic is authenticated and encrypted only when you set a token and TLS. The server never executes skill content.

---

## Vulnerability Reporting

### Reporting Security Issues
**IMPORTANT**: Do not create public GitHub issues for reporting security vulnerabilities.
**Instead**:
1. Contact the security team directly via email at `security@example.com`.
2. Your report should include a clear description of the vulnerability, precise reproduction steps, the potential impact, and an optional suggestion for a fix.

**Response Service Level Agreement (SLA)**:
- Initial response within 48 hours.
- Triage completed within 1 week.
- Fix timeline determined by the severity of the vulnerability.

### Security Advisory Process
1. Private disclosure of the vulnerability to project maintainers.
2. Coordinated patch development.
3. Publishing a security advisory (typically via GitHub Security Advisory).
4. Assigning a Common Vulnerabilities and Exposures (CVE) identifier, if applicable.
5. Public disclosure, after a patch is made available.

---

## Compliance

### Industry Standards
- **OWASP Top 10**: Mitigations for Top 10 vulnerabilities are documented.
- **CWE Top 25**: The Threat Model addresses the 25 most dangerous software errors.
- **NIST Cybersecurity Framework**: Security posture aligns with NIST CSF.

### Data Privacy
- `skrills` keeps its data on the machine it runs on. That includes personal data: subagent prompts and outputs, command history in the analytics cache, and usage metrics.
- `skrills` holds no compliance certification and has no audit trail that would serve as SOC 2 evidence; see [Audit Logging](audit-logging.md).

**See**: [Compliance section in Audit Logging](audit-logging.md#compliance)

---

## Security Testing

### Continuous Security
**Automated Checks (CI/CD)**: Security checks run in the CI/CD pipeline.
```yaml
# .github/workflows/audit.yml (pushes, pull requests and weekly)
- run: cargo audit
- run: cargo deny check licenses
- run: cargo deny check bans
- run: cargo deny check sources

# .github/workflows/ci.yml
- run: cargo clippy --workspace --all-targets --all-features -- -D warnings
```

### Recommended Manual Testing
- **Penetration Testing**: Conduct manual penetration testing covering bearer-token bypass and brute force, `Host` and `Origin` checks, path traversal, and TLS configuration.
- **Fuzzing**: The repository has no fuzz targets yet; MCP messages and skill frontmatter are the inputs to start with.
- **Security Audits**: Perform annual third-party security audits, conduct code reviews for sensitive changes, and implement continuous dependency scanning.

---

## Security Hardening

### Operating System Level

#### Linux
Configure SELinux/AppArmor contexts and profiles to strictly restrict `skrills` process permissions.

#### macOS
Ensure `skrills` is properly code signed and notarized.

### Container Security
When deploying in containers (e.g., Docker/Podman), use a `distroless` base image, configure the application to run as a non-root user, and apply security options such as `--read-only` and `--cap-drop=ALL`.

### Network Hardening
- **Firewall Rules (iptables)**: Implement stringent firewall rules to allow only necessary ports and rate-limit incoming connections.
- **Network Segmentation**: Restrict access to skill directories and require VPN for administrative access when exposing the MCP server.

---

## Security Contacts

- **Security Team**: `security@example.com`
- **Vulnerability Disclosure**: `security@example.com`

---

## Additional Resources

- [OWASP Secrets Management Cheat Sheet](https://cheatsheetseries.owasp.org/cheatsheets/Secrets_Management_Cheat_Sheet.html)
- [HashiCorp Vault Documentation](https://www.vaultproject.io/docs)
- [AWS Secrets Manager Best Practices](https://docs.aws.amazon.com/secretsmanager/latest/userguide/best-practices.html)
- [OWASP MCP Security Guidelines](https://owasp.org/)
- [Rust Security Guidelines](https://rust-lang.github.io/api-guidelines/security.html)
- [CIS Benchmarks](https://www.cisecurity.org/cis-benchmarks/)
- [NIST Cybersecurity Framework](https://www.nist.gov/cyberframework)

---

## Document History

| Version | Date | Changes |
|---------|------|---------|
| 2.0 | 2025-11-30 | Added threat model, secrets management, rate limiting, audit logging |
| 1.0 | 2025-01-01 | Initial security documentation |
