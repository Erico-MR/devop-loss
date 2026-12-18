# devop-loss — Task Backlog

This backlog tracks the milestones defined in the project specification.
Status values: `[x]` done and verified, `[ ]` planned.

## Phase 0 — Architecture and repository foundation

- [x] Inspect repository state and confirm product scope
- [x] Write architecture overview (`docs/architecture/overview.md`)
- [x] Record key architecture decisions (`docs/architecture/decisions/`)
- [x] Initialize Rust project with pinned toolchain (`rust-toolchain.toml`)
- [x] Establish format, lint and test commands (`Makefile`, CI workflow)
- [x] Create initial GitHub Actions CI workflow
- [x] Repository hygiene files (`LICENSE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `CHANGELOG.md`)

## Phase 1 — Functional system-monitoring MVP

- [x] CLI entry point with Clap (`dashboard`, `system`, `metrics`, `processes`, `hosts`, `collectors`, `config`, `doctor`, `version`, `logs`, `alerts`)
- [x] Configuration loading, validation, env overrides, redacted output, `config init`
- [x] Collector abstraction and registration-based registry
- [x] Native system collector (CPU global/per-core, memory, swap, disks, disk I/O, network, load average, uptime, host info)
- [x] Process collection (PID, name, user, CPU, memory, threads where available, state, runtime)
- [x] Bounded metric history buffer with min/max/avg/rate
- [x] Ratatui TUI foundation with crossterm event handling and resize support
- [x] Overview dashboard (CPU, memory, disks, network, processes summary, collector health, freshness, sparklines)
- [x] System detail view (per-core CPU, memory/swap, filesystems, interfaces, host info)
- [x] Processes view with sorting (CPU/memory/PID), filtering and details overlay
- [x] Settings view (effective configuration, redacted) and Help overlay
- [x] Pause/resume, manual refresh, graceful shutdown, clear loading/stale/error states
- [x] Keyboard navigation (views, panels, overlays, search/filter, discoverable footers)
- [x] Graceful behavior on small terminals and ASCII fallback
- [x] Unit tests (config, redaction, metrics, history, collector mapping, CLI parsing, registry, TUI state)
- [x] TUI rendering tests (overview, navigation, resize, small terminal, errors, stale data, pause/resume)
- [x] Integration tests (CLI commands, system collector, JSON output schema)
- [x] Dockerfile (multi-stage, non-root) and documented host-monitoring limits
- [x] Initial README and development guide
- [x] Initial Docker build validation

## Phase 2 — Metrics and Prometheus

- [ ] Prometheus exposition/OpenMetrics parser (names, labels, timestamps, types)
- [ ] Prometheus scrape collector (HTTP/HTTPS, auth/TLS config, timeouts)
- [ ] External Prometheus query API client
- [ ] Collector configuration for exporter endpoints (node-exporter, cAdvisor, and others)
- [ ] Metrics explorer TUI view (discovery, search, labels, time range)
- [ ] Time-series panels and multiple metric panels
- [ ] Local history mode with retention and cleanup
- [ ] Persistence metadata in SQLite
- [ ] Prometheus collector integration tests with mock endpoints
- [ ] Documented metric source and freshness indicators

## Phase 3 — Logs and alerting

- [ ] Unified log source abstraction with bounded buffers and dropped-entry counters
- [ ] Local log file source with follow mode
- [ ] journald source (Linux, where permitted)
- [ ] Logs TUI view (search, regex with limits, severity, timestamps, source labels, context)
- [ ] Alert rule schema and expression model (threshold and metric conditions)
- [ ] Alert evaluation loop (pending/`for` duration, evaluation interval)
- [ ] Alert lifecycle states (OK, PENDING, FIRING, RESOLVED, ERROR), history and acknowledgment
- [ ] Webhook notifications with retry limits and secret redaction
- [ ] Active alerts on Overview and Alerts TUI view
- [ ] Alert engine unit tests and webhook integration tests

## Phase 4 — Infrastructure integrations

- [x] Docker collector over Engine API (Unix socket/TCP/named pipe, read-only GET requests; enabled by default on the host socket with opt-out)
- [x] Docker TUI view (containers, CPU/memory, network/block I/O, restarts, health, on-demand recent logs) and `devop-loss docker` CLI
- [x] Clear permission errors and security warnings for Docker socket access; default socket wiring in `docker-compose.yml` and docs
- [ ] Kubernetes collector with kube-rs (contexts, nodes, namespaces, pods, workloads, events, metrics)
- [ ] Kubernetes TUI view with context/namespace filters, monitoring-only
- [ ] OpenTelemetry integration with documented scope
- [ ] Additional Prometheus exporters support and integration health views
- [ ] Integration tests with mocks/fixtures for Docker and Kubernetes

## Phase 5 — Public distribution

- [ ] Cross-platform binary release workflow (Linux/macOS/Windows x86_64 and arm64)
- [ ] SHA-256 checksums, version metadata, release notes, SBOM/provenance
- [ ] Multi-arch Docker image publishing to GHCR (`linux/amd64`, `linux/arm64`)
- [x] npm installer/launcher package with checksum verification, argument/signal forwarding and local install tests (release publishing not executed)
- [ ] PyPI installer/launcher package with Trusted Publishing
- [ ] Version synchronization across all channels and release recovery docs

## Phase 6 — Multi-host and extensibility

- [ ] Remote agent design with authenticated encrypted transport (gRPC over TLS/mTLS)
- [ ] Host identity, labels, groups, registry and connection health
- [ ] Remote metrics and logs with per-host dashboards
- [ ] Hosts TUI view for remote hosts
- [ ] Plugin/extension contract if justified
- [ ] Certificate provisioning, rotation and revocation documentation
