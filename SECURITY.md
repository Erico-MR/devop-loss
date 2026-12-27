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
- Access to the Docker socket is effectively host-level control. The Docker
  collector is enabled by default on the local host socket and only sends
  read-only HTTP GET requests. Disable it with `collectors.docker.enabled=false`
  when it is not wanted, and mount the socket read-only in containers.
- Configuration output and error text redact secret-looking values. Never rely
  on this as the only protection: restrict configuration file permissions.
  `devop-loss config init` writes files with mode `0600` on Unix.
- TLS certificate verification is never disabled by default.
- Collector failures are isolated and must not crash the application or hide
  stale/degraded state.

## Dependency security

CI runs a RustSec audit (`cargo audit` via `rustsec/audit-check`) on the
committed `Cargo.lock`.

## Secrets

Never commit tokens, passwords, private keys or credentials. Publishing
credentials live in GitHub Actions Secrets (`NPM_TOKEN`, `DOCKERHUB_USERNAME`,
`DOCKERHUB_TOKEN`) or use trusted publishing / OIDC.
