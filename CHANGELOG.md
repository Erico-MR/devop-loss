# Changelog

All notable changes to this project are documented in this file.
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)
and this project adheres to [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Docker monitoring collector (read-only Docker Engine API GET client over Unix socket, TCP or Windows named pipe): containers, states, health, restarts, CPU %, memory, network/block I/O, ports, mounts, networks and on-demand logs. Enabled by default on `/var/run/docker.sock` with configurable `collectors.docker.socket` / `timeout`, env overrides and `DOCKER_HOST` support.
- Docker TUI view (`5`) with filter, container table, detail + logs overlay and Docker summary on Overview; `devop-loss docker` CLI command (`--logs CONTAINER --tail N`, table/JSON) and `collector-docker` doctor check.
- `docker-compose.yml` wiring the host Docker socket read-only with socket group access by default; documented host-namespace, permission and security caveats.
- npm installer/launcher package (`package.json`, `npm/`): platform detection, GitHub Release download, SHA-256 verification against `sha256sums.txt`, managed install directory, argument/stdio/signal/exit-code forwarding, local release-build fallback and tests (no runtime dependencies). Release workflow prepared for binary archives, checksums and npm publishing (no signing/attestation).
- Initial Rust project foundation: pinned toolchain, Cargo manifest, CI workflow,
  Makefile, repository documentation and MIT license.
- Native system collector (`system`) with CPU global/per-core, memory, swap,
  filesystems, disk I/O, network, load average (where supported), uptime, host
  information and process rows.
- Collector abstraction and registration-based registry with health states,
  lifecycle management and fault isolation.
- Unavailable-collector reporting for enabled but unimplemented integrations
  (prometheus, kubernetes) with clear messages.
- Normalized metric samples and bounded in-memory history (ring buffers,
  min/max/avg/rate, downsampling, series eviction).
- Interactive Ratatui TUI with Overview, System, Processes and Settings views,
  Help and Process detail overlays, keyboard navigation, sorting, filtering,
  pause/resume, manual refresh, stale/error/loading indicators, small-terminal
  message and ASCII fallback.
- CLI commands: `dashboard`, `system`, `metrics`, `processes`, `hosts`,
  `collectors list|status`, `config init|validate|show`, `doctor`, `version`;
  `logs` and `alerts` return exit code 3 with a roadmap message.
- YAML configuration with defaults, validation, environment overrides, secret
  redaction and `config init` with restrictive permissions on Unix.
- JSON output envelopes with `schema_version: 1` for non-interactive commands.
- Multi-stage non-root Dockerfile and Docker operations documentation.
- Unit, CLI integration and TUI rendering tests.

### Known limitations

- Live-only metrics mode; local history and external Prometheus query modes are
  planned for Phase 2.
- Logs explorer and alert engine are not implemented (Phase 3).
- Kubernetes and OpenTelemetry integrations are not implemented (Phase 4).
- Docker log viewing is on-demand (recent tail in the detail overlay / CLI);
  live log streaming is Phase 3.
- Multi-host monitoring is not implemented (Phase 6).
- The npm package is implemented locally; publishing requires setting the real repository owner and `NPM_TOKEN` and running the release workflow (not executed in this environment). PyPI is not implemented (Phase 5).
- Load average is unavailable on Windows and load metrics are omitted there.
