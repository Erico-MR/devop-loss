# Security policy

## Supported versions

devop-loss is pre-1.0. Security fixes are applied to the latest version on the
main branch.

## Reporting a vulnerability

Please report suspected vulnerabilities privately to the repository
maintainers (for example through GitHub private vulnerability reporting) rather
than opening a public issue. Include:

- affected version (`devop-loss version`) and platform;
- steps to reproduce;
- impact and any proof-of-concept details;
- suggested fix if known.

Do not include real credentials, tokens or production data in reports.

## Security model and permissions

- devop-loss does not require root for local system monitoring.
- No destructive actions (process termination, Kubernetes mutations) exist in
  the current build.
- Optional integrations that grant host-level access are disabled by default.
  Access to the Docker socket is effectively host-level control; the Docker
  collector (future Phase 4) must remain an explicit opt-in with documented
  risks and read-only access where possible.
- Configuration output and error text redact secret-looking values. Never rely
  on this as the only protection: restrict configuration file permissions.
  `devop-loss config init` writes files with mode `0600` on Unix.
- TLS certificate verification will never be disabled by default for future
  HTTP/remote integrations.
- Network-facing or remote-management endpoints must use authenticated,
  encrypted transport (planned Phase 6).
- Collector failures are isolated and must not crash the application or hide
  stale/degraded state.

## Dependency security

CI runs a RustSec audit (`cargo audit` via `rustsec/audit-check`) on the
committed `Cargo.lock`. Dependency and license policy checks with `cargo deny`
will be added where practical.

## Secrets

Never commit tokens, passwords, private keys or credentials. The npm and PyPI
publishing credentials are expected to live in GitHub Actions Secrets or use
Trusted Publishing / OIDC when those workflows are added.
