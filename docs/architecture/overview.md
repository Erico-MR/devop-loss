# Architecture overview

## Goals

devop-loss is a terminal-first observability platform written in Rust. It must:

- work locally with no external monitoring stack;
- keep integrations optional and isolated;
- render efficiently in a terminal and stay keyboard-driven;
- keep UI, collection, metrics, configuration and storage separate;
- fail visibly: no silent data loss or hidden collector errors;
- bound memory and resource usage.

## High-level components

```text
src/
├── main.rs              Process entry point, runtime creation, exit codes
├── lib.rs               Library exports (used by integration tests)
├── cli/                 Clap definitions, parsing tests, TTY requirement flag
├── commands/            Non-interactive command handlers (table/JSON output)
├── config/              YAML schema, loading, validation, env overrides, redaction
├── core/
│   ├── error.rs         Typed AppError, exit codes, secret redaction
│   ├── collector.rs     Collector trait, health model, descriptors
│   └── registry.rs      Registration, lifecycle, fault-isolated collection
├── collectors/
│   ├── mod.rs           Built-in registration, unavailable integrations, catalog
│   ├── docker/          Read-only Docker Engine client + Docker collector
│   └── system/          Native system collector, snapshot model, metric mapping
├── metrics/
│   ├── sample.rs        MetricSample, MetricType, series keys, name normalization
│   └── history.rs       Bounded SeriesBuffer, HistoryStore, stats and rates
├── app/                 UI-independent application state and key handling
├── tui/                 Ratatui rendering, theme, terminal loop and shutdown
├── dashboard/           Native dashboard model, folder loader, panel execution, text renderer
├── datasources/         Prometheus datasource registry, config, resolver, connection state
├── integrations/
│   ├── prometheus/      Prometheus HTTP API client, query/result models, time parsing
│   ├── exporters/       Exporter registry, adapters and /metrics exposition parser
│   └── grafana/         Grafana JSON parser/importer, panel mapper, exporter, CLI generator
├── format.rs            Shared human-readable formatting helpers
└── logging.rs           Tracing setup (stderr for CLI, file for TUI)
```

## Runtime data flow

1. `main` parses the CLI, initializes logging and builds a Tokio multi-thread runtime.
2. Interactive `dashboard`:
   - loads and validates configuration (`Config::load_effective`);
   - creates `App` with the built-in registry (`register_builtin_collectors`);
   - `tui::run` enters raw mode/alternate screen, installs a panic hook and signal listener;
   - starts collectors (`registry.start_all`), then periodically runs `collect_all` on a runtime handle;
   - applies outcomes to app state (`record_outcomes`): metrics go to `HistoryStore`, the system collector snapshot updates typed views and process rows, errors set degraded health and error text;
   - draws only when data changed, a key arrived or the terminal resized.
3. Non-interactive commands create a one-shot collector, start/collect/stop it, then print a table or JSON envelope.

Collection uses `spawn_blocking` for `sysinfo` calls so blocking OS reads do not stall the async runtime.

## Collector model

`Collector` (in `core/collector.rs`) defines:

- `descriptor()`: stable id, display name, description, capabilities;
- `start(ctx)`: initialization/baseline with `CollectorContext`;
- `collect()`: periodic `Vec<MetricSample>`;
- `health()`: state (`Starting`, `Healthy`, `Degraded`, `Unavailable`, `Stopped`), last success, last error, message, sample count;
- `stop()`: shutdown.

`CollectorRegistry` owns collectors as `Arc<dyn Collector>`, deduplicates by id, and runs lifecycle calls independently: one failing collector does not prevent others from running.

Integrations that are enabled in configuration but not implemented in this build are registered as `UnavailableCollector`: they start without crashing, report `UNAVAILABLE`, and return a clear error on collection.

### System collector

`SystemCollector` keeps one `sysinfo::System`, `Disks`, `Networks` and `Users` behind a mutex inside an `Arc`, refreshed inside `spawn_blocking`. It:

- enforces `MINIMUM_CPU_UPDATE_INTERVAL` between CPU refreshes for meaningful CPU percentages;
- computes disk and network rates from total counter deltas divided by elapsed time;
- builds a typed `SystemSnapshot` plus process rows;
- maps the snapshot to normalized metrics with a pure function `snapshot_to_metrics` (unit-tested with synthetic snapshots).

## Metrics model

`MetricSample` contains name, value, timestamp (UTC), labels (`BTreeMap`), source collector id, metric type (`gauge`/`counter`/`unknown`) and optional unit. `series_key` produces a stable key with sorted labels.

`HistoryStore` holds bounded `SeriesBuffer` ring buffers (default 120 points per series, 256 series maximum). It supports min/max/avg, rate per second, average interval, freshness age, downsampling for sparklines, and evicts the least recently updated series when at capacity. Non-finite values and out-of-order points are rejected.

## Storage strategy

- Local metrics are live-only with bounded in-memory history (120 points per series, 256 series maximum). Configuration metadata is YAML. Nothing is persisted except the optional config file, dashboard files and logs.
- Prometheus datasources are queried live through the Prometheus HTTP API; devop-loss stores no local time-series data for them.
- `metrics.mode: history|external` is accepted by configuration validation but currently warns and uses live mode. Dashboards use the `datasources` section, not `metrics.mode`.

## UI architecture

`App` holds all state and handles key events with no terminal I/O, so it is testable. `tui/render.rs` renders `App` with Ratatui using plain text bars/sparklines, which gives full control over ASCII fallback and avoids hidden magic in widgets. The event loop polls crossterm events with a bounded wait, redraws only when dirty, supports resize events, and restores the terminal on quit, panic and `SIGTERM` (Unix) / `Ctrl+C`.

Views: Overview (7 focusable panels, including a Docker summary), System (4 focusable panels), Processes (sortable/filterable table with detail overlay), Docker (filterable container table with detail + on-demand logs overlay), Dashboard (Grafana-style panels), Settings (redacted effective config), Help overlay.

### Docker collector

`DockerCollector` (in `collectors/docker/`) uses a small read-only HTTP/1.1 GET client (`client.rs`) over a Unix socket, TCP or Windows named pipe; no extra HTTP crate is required. It pings `/version`, lists containers (`/containers/json?all=1`), inspects each container (`/containers/{id}/json`), fetches one-shot stats for running containers in parallel (bounded worker count) and decodes container logs on demand (multiplexed non-TTY frames and raw TTY output). All blocking I/O runs in `spawn_blocking`. Errors are mapped to actionable messages (permission denied, socket not found, connection refused, timeout, API error). Unreachable Docker never crashes the app: health becomes `UNAVAILABLE` (or `DEGRADED` after a previous success) and the last snapshot stays visible with a stale warning.

## Security model

- Least privilege: no root needed; no destructive operations.
- The Docker collector is enabled by default on the local host socket and performs only read-only GET requests. Socket permissions and the opt-out (`collectors.docker.enabled=false`) are documented; Kubernetes remains disabled by default.
- Secret redaction in config output and error text.
- Collector errors are isolated and sanitized before display.
- Bounded buffers and bounded in-memory state.
- TLS verification stays enabled by default for HTTP clients.

## Platform differences

- Load average is unsupported on Windows in `sysinfo` 0.40; the collector stores `None`, omits `system.load.*` metrics and the UI shows "unavailable on this platform".
- Disk I/O and thread counts are exposed "where supported" by the OS.
- Host-monitoring inside containers requires explicit namespace sharing; see `docs/operations/docker.md`.
