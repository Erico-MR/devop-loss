# devop-loss

<p align="center">
  <img src="https://raw.githubusercontent.com/Erico-MR/devop-loss/main/logo.png" alt="devop-loss logo" width="320">
</p>

<p align="center">
  <a href="https://www.npmjs.com/package/devop-loss"><img src="https://img.shields.io/npm/v/devop-loss" alt="npm version"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue.svg" alt="MIT license"></a>
</p>

**Terminal-first observability and monitoring platform.**

devop-loss brings host health, CPU, memory, filesystems, disk I/O, network, processes, metrics, logs and alerts into one keyboard-driven terminal application. It works usefully on a machine with **no monitoring stack installed**. Prometheus, Docker, Kubernetes and OpenTelemetry integrations are optional capabilities, not runtime dependencies.

## Features

- **Real system monitoring** with a native Rust collector (`sysinfo`):
  - CPU utilization, global and per logical core
  - RAM and swap usage
  - Filesystems capacity, utilization and disk I/O where the OS exposes counters
  - Network interfaces, throughput, total bytes, packets and receive errors
  - Load average where supported (omitted on Windows, never faked)
  - Uptime, hostname, OS, kernel and architecture
  - Process table: PID, name, user, CPU %, memory, memory %, thread count where available, state, runtime
- **Docker monitoring** through the Docker Engine API (read-only GET requests) over the default host socket `/var/run/docker.sock` (or `DOCKER_HOST`, a Windows named pipe, `tcp://` or `http://`): containers and states, health, restarts, CPU %, memory used/limit/%, network and block I/O totals, ports, mounts, networks and on-demand container logs. The Docker view (`5`) shows a live log pane on the right for the selected container (last 200 lines, refreshed every second): press `Tab` to focus it, `↑`/`↓`/`PageUp`/`PageDown`/`Home`/`End` to scroll, `Esc` to return to the table. Missing daemon, inaccessible socket and permission errors are shown clearly. Enabled by default; disable with `collectors.docker.enabled=false`.
- **Prometheus and datasource integration**: register Prometheus-compatible datasources (`http`/`https`, custom ports and base paths, basic/bearer auth through environment variables, custom headers, timeouts, custom CA), run instant and range PromQL queries (`query`), and inspect server version and health. See [observability operations](docs/operations/observability.md).
- **Exporter integration**: register standard exporters (node-exporter, cAdvisor, blackbox, PostgreSQL, MySQL, Redis, NGINX, HAProxy, Docker, Kubernetes, custom), parse `/metrics` exposition text, detect metric families and labels, and scrape directly. Exporters already scraped by a Prometheus datasource are marked and refused unless `--direct` is passed.
- **Grafana dashboards in the terminal**: put Grafana JSON files in a dashboard folder (`dashboard.dir`, or `./dashboard`), run `devop-loss` once and the dashboard view opens automatically with Grafana-style panels: colored stat tiles, gauge bars, timeseries charts, tables. Import/export, datasource resolution, compatibility reports, panel commands and shell generation are also available. Unsupported elements are reported, never silently dropped. Legacy dashboards with `rows` and panel types such as `singlestat` are also converted.
- **Interactive Ratatui TUI** with dark/light theme, responsive layout, small-terminal handling, ASCII fallback, sparkline history and clear loading/stale/error states.
- **Views:** `1` Overview, `2` System, `4` Processes, `5` Docker, `6` Dashboard, `0` Settings, plus Help, Process detail, Container detail + logs and Dashboard panel detail overlays. When a dashboard folder has JSON files, startup opens the Dashboard view directly.
- **Collector abstraction and registry** with fault isolation: a failed or unavailable collector never crashes the app; it is shown as `DEGRADED` or `UNAVAILABLE` with an error summary and last success time.
- **Configuration** in YAML at `~/.config/devop-loss/config.yaml`, with validation, environment-variable overrides, `config init/validate/show`, and secret redaction.
- **Non-interactive CLI** with human-readable tables and stable JSON output (`--output json`).
- **Bounded memory**: ring buffers for metric history and bounded series count.
- **Multi-stage Dockerfile** that runs the process as a non-root user, with documented host-monitoring limits.

## Architecture

```text
                 +---------------------------------------------+
                 |  CLI (Clap)  ->  TUI (Ratatui + Crossterm)  |
                 |  commands/        app/ state + key handling |
                 +----------------------+----------------------+
                                        |
                         CollectorRegistry (core/)
                         registration + fault isolation
                                        |
                      +-----------------+-----------------+
                      |                                   |
                system (live)                        docker (live)
                collectors/system/                   collectors/docker/
                      |
        MetricSample (metrics/)  ->  HistoryStore (bounded series)
              |
              v
        Overview / System / Processes views, CLI tables, JSON output
```

- UI, collection, configuration and metrics are separate modules; integrations are not hard-coded into the TUI.
- The collector trait lives in [`src/core/collector.rs`](src/core/collector.rs); the registry in [`src/core/registry.rs`](src/core/registry.rs).
- See [architecture overview](docs/architecture/overview.md).

## Installation

### From source

Requires Rust stable (pinned by `rust-toolchain.toml`, currently `1.100.1`).

```bash
git clone https://github.com/Erico-MR/devop-loss.git
cd devop-loss
cargo build --release --locked
./target/release/devop-loss
```

### npm

The npm package is a thin installer/launcher for the native Rust binary. It detects the OS and CPU architecture, downloads the matching GitHub Release archive, verifies its SHA-256 checksum against `sha256sums.txt`, installs the binary in `~/.devop-loss/bin/v<version>/` and forwards arguments, stdio, exit code and terminal signals.

```bash
npm install -g devop-loss
devop-loss
```

`devop-loss --version` uses the published release when available. For a local checkout, build first and install from the directory (the postinstall script copies `target/release/devop-loss`):

```bash
cargo build --release --locked
npm install -g .
devop-loss --version
```

Useful variables: `DEVOP_LOSS_BINARY=/path/to/devop-loss` (skip download and run a specific binary), `DEVOP_LOSS_SKIP_DOWNLOAD=1` (skip the postinstall download), `DEVOP_LOSS_DOWNLOAD_BASE` (override the release download URL), `DEVOP_LOSS_HOME` (override the managed install home). If the postinstall cannot install the native binary (unsupported platform or failed download/checksum), it prints the reason and exits with code 1 so the failed install is visible; set `DEVOP_LOSS_SKIP_DOWNLOAD=1` or `DEVOP_LOSS_BINARY` to opt out. No signing or attestation is added. The package has no runtime dependencies.

Run `npm run test:npm` to execute the installer/launcher tests.

### Docker

```bash
# Start the Prometheus + node-exporter + devop-loss stack in the background
docker compose up -d

# Run CLI commands inside the running devop-loss container (entrypoint is not applied)
docker compose exec devop-loss devop-loss system
docker compose exec devop-loss devop-loss dashboard show node-exporter-terminal

# Open the interactive TUI: use `run --rm` (or attach to the running container)
docker compose run --rm devop-loss

# Or build the image locally
docker build -t devop-loss:dev .
```

`docker-compose.yml` uses the published image `ercdockercr/devop-loss` and mounts the host Docker socket read-only (`/var/run/docker.sock:/var/run/docker.sock:ro`). The image entrypoint detects the socket group at start, adds the non-root user `devop-loss` to it, then drops privileges; no `.env` or `DOCKER_GID` setting is needed. The `devop-loss` service keeps `stdin_open` and `tty` set, so the TUI stays alive after `docker compose up -d` and `docker compose exec` works. The entrypoint passes its arguments to `devop-loss`: `docker compose run --rm devop-loss system` works without repeating the binary name, while `exec` does not run the entrypoint and needs the full command (`docker compose exec devop-loss devop-loss system`). In Docker, the built-in **Overview/System** data is the devop-loss **container**, not the host; mount host paths or namespaces, or query Prometheus/node-exporter, for host values. Read [docs/operations/docker.md](docs/operations/docker.md) before relying on those numbers.

## Quick start

```bash
# Interactive dashboard (requires a TTY; uses built-in defaults if no config exists)
devop-loss

# Optional: create a configuration file
devop-loss config init

# Check the environment and collector health
devop-loss doctor

# One-shot snapshots
devop-loss system
devop-loss system --output json
devop-loss metrics --output json
devop-loss processes

# Docker containers (uses /var/run/docker.sock by default)
devop-loss docker
devop-loss docker --output json
devop-loss docker --logs web --tail 100
```

### Keyboard shortcuts

| Key | Action |
| --- | --- |
| `1` / `2` / `4` / `5` / `0` | Overview / System / Processes / Docker / Settings |
| `Tab` / `Shift+Tab` | Move focus between panels (Docker view: container table / live logs pane) |
| `↑` `↓` / `j` `k` | Move selection or scroll the focused panel (Docker logs pane: scroll lines) |
| `c` / `m` / `s` | Sort processes by CPU / memory / cycle sort field (CPU → memory → PID) |
| `/` | Filter processes by name, user or PID (`Enter` apply, `Esc` cancel) |
| `Enter` | Open process details (Processes view) or container details + on-demand logs (Docker view) |
| `r` | Reload container logs in the container detail overlay |
| `p` | Pause / resume live updates |
| `r` | Refresh now |
| `Esc` | Close overlay, clear filter or return to Overview |
| `?` | Show keyboard shortcuts |
| `q` / `Ctrl+C` | Quit |

`Ctrl+C` and `SIGTERM` trigger a graceful shutdown and restore the terminal.

## CLI reference

Global options:

- `--config <PATH>`: configuration file path (also `DEVOP_LOSS_CONFIG`)
- `--output table|json`: output format for non-interactive commands

| Command | Description | Requires TTY | JSON support |
| --- | --- | --- | --- |
| `devop-loss` / `dashboard` | Interactive dashboard (auto-opens dashboards from the dashboard folder) | yes | no |
| `system` | One-shot host snapshot (CPU, memory, disks, network, load) | no | yes |
| `metrics` | Current normalized metric samples | no | yes |
| `processes` | Process table snapshot | no | yes |
| `docker [--logs CONTAINER] [--tail N]` | Docker containers, resources and optional recent logs | no | yes |
| `hosts` | Host information (local host in this build) | no | yes |
| `collectors list` | Known collectors, availability and status | no | yes |
| `collectors status` | Start collectors, collect once, print health | no | yes |
| `config init [--force]` | Write default configuration file | no | yes |
| `config validate` | Validate configuration and print warnings | no | yes |
| `config show` | Effective configuration with secrets redacted | no | yes |
| `doctor` | Check config, TTY, collector and platform support | no | yes |
| `version` | Print version | no | yes |
| `datasource list/add/remove/inspect/test/set-default` | Manage Prometheus-compatible datasources (`list` shows live `connected` state) | no | most commands |
| `connect --url URL [--name NAME] [--default]` | Test a Prometheus datasource live, register it as default and unlock dashboards; alias `datasource connect` | no | yes |
| `exporter list/add/remove/inspect/test/scrape [--direct]` | Manage and scrape Prometheus exporters | no | most commands |
| `query --datasource NAME --expr PROMQL [--start --end --step]` | Run instant or range PromQL queries | no | yes |
| `dashboard list/import/export/show/inspect/generate-cli/panel/open` | Manage, render, export and open dashboards (query commands require a live-connected datasource) | `open` only | most commands |
| `logs [--follow]` | Not available in this build — exits with code 3 | no | no |
| `alerts` | Not available in this build — exits with code 3 | no | no |

### Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success |
| `1` | Runtime or configuration error, or blocking doctor failure |
| `2` | CLI usage error (invalid command or option) |
| `3` | Command or integration not available in this build |

### JSON output schemas

JSON envelopes include `"schema_version": 1`. The schema is versioned so fields can evolve predictably.

- `system --output json`: `schema_version`, `timestamp`, `host` (`hostname`, `os_*`, `kernel_version`, `cpu_arch`, `uptime_seconds`, `logical_cpus`, `in_container`), `cpu`, `memory`, `disks`, `networks`, `load_average`, `process_summary`
- `metrics --output json`: `schema_version`, `timestamp`, `count`, `samples[]` with `name`, `value`, `timestamp`, `labels`, `source`, `type`, `unit`
- `processes --output json`: `schema_version`, `timestamp`, `count`, `processes[]`
- `docker --output json`: `schema_version`, `timestamp`, `endpoint`, `daemon_version`, `api_version`, `summary`, `containers[]` (each with id, short_id, name, image, state, status, health, restart_count, created_unix, started_at, CPU/memory/network/block I/O, pids, ports, mounts, networks)
- `docker --logs CONTAINER --output json`: `schema_version`, `container`, `count`, `logs[]` with `stream` (`stdout`/`stderr`) and `message`
- `collectors status --output json`: `schema_version`, `collectors[]` with `id`, `state`, `last_success`, `last_error`, `message`, `samples_collected`
- `doctor --output json`: `schema_version`, `healthy`, `checks[]` with `name`, `status`, `detail`

Metric names currently produced by the system collector:

```text
system.cpu.usage
system.cpu.count
system.cpu.core.usage{core="N"}
system.memory.usage, system.memory.used_bytes, system.memory.total_bytes, system.memory.available_bytes
system.swap.usage, system.swap.used_bytes, system.swap.total_bytes
system.filesystem.usage{mount,device,fstype}, system.filesystem.used_bytes, total_bytes, available_bytes
system.disk.read_bytes_per_second, write_bytes_per_second, read_bytes_total, written_bytes_total
system.network.receive_bytes_per_second{iface}, transmit_bytes_per_second, received_bytes_total,
       transmitted_bytes_total, packets_received_total, packets_transmitted_total, errors_received_total
system.load.1, system.load.5, system.load.15   (not present on Windows)
system.uptime_seconds
system.processes.total, system.processes.running

docker.containers.total, running, paused, stopped, restarting, unhealthy
docker.container.cpu.usage{name,image,state}
docker.container.memory.used_bytes, memory.limit_bytes, memory.usage{name,image,state}
docker.container.network.received_bytes_total, transmitted_bytes_total{name,image,state}
docker.container.block.read_bytes_total, written_bytes_total{name,image,state}
docker.container.restarts, pids{name,image,state}
```

## Prometheus, exporters and Grafana dashboards

### Connect your own Prometheus

devop-loss reads your existing Prometheus HTTP API. It does not start or replace Prometheus.

**With npm (binary on the host):**

```bash
npm install -g devop-loss
devop-loss connect --url http://127.0.0.1:9090 --name prometheus
```

`connect` tests the server live, saves it as the default datasource in `~/.config/devop-loss/config.yaml`, sets `dashboard.datasource` and unlocks dashboards.

**With Docker:** the container must reach Prometheus. Use `http://host.docker.internal:9090` with `--add-host=host.docker.internal:host-gateway` on Linux (Docker Desktop provides that name), `http://prometheus:9090` for a service in the same Compose project, or the LAN/public URL for a remote server. Mount a config file that declares the datasource:

```yaml
datasources:
  - name: prometheus
    type: prometheus
    url: http://host.docker.internal:9090
    is_default: true
dashboard:
  dir: /home/devop-loss/dashboards
  datasource: prometheus
```

```bash
docker run --rm -it --add-host=host.docker.internal:host-gateway \
  -v "$PWD/devop-loss-config.yaml:/home/devop-loss/.config/devop-loss/config.yaml:ro" \
  -v "$PWD/dashboard:/home/devop-loss/dashboards:ro" \
  ercdockercr/devop-loss:latest
```

### Connect your own node_exporter

Run node_exporter on the host, scrape it with your Prometheus, then connect devop-loss to that Prometheus:

```bash
# 1. node_exporter on the Linux host
docker run -d --name node-exporter --restart unless-stopped \
  --net=host --pid=host -v "/:/host:ro,rslave" \
  prom/node-exporter:v1.8.2 --path.rootfs=/host

# 2. add to your prometheus.yml (target depends on where Prometheus runs), then reload
# scrape_configs:
#   - job_name: node-exporter
#     static_configs:
#       - targets: ["localhost:9100"]

# 3. check through devop-loss
devop-loss connect --url http://127.0.0.1:9090 --name prometheus
devop-loss query --expr 'up{job="node-exporter"}'
```

Without Prometheus, read node_exporter directly for checks: `devop-loss exporter add --name node-exporter --type node-exporter --url http://192.168.1.10:9100/metrics` then `devop-loss exporter test node-exporter`. Dashboards still need a Prometheus datasource.

Add a public Grafana dashboard (JSON, for example Node Exporter Full ID 1860):

```bash
mkdir -p ~/.config/devop-loss/dashboards
curl -fsSL https://grafana.com/api/dashboards/1860/revisions/latest/download \
  -o ~/.config/devop-loss/dashboards/node-exporter-full.json
devop-loss dashboard inspect node-exporter-full
devop-loss
```

Full steps for npm and Docker, host addresses and dashboard files are in [docs/operations/observability.md](docs/operations/observability.md#use-your-own-prometheus-npm-or-docker).

### Commands

```bash
# One command: test Prometheus live, save it as default and unlock dashboards
devop-loss connect --url http://127.0.0.1:9090 --name prometheus-prod

# Register and test a Prometheus server (secret comes from an environment variable)
export PROMETHEUS_TOKEN=your-secret-token
devop-loss datasource add --name prometheus-prod --url https://prometheus.example.com \
  --auth-type bearer --token-env PROMETHEUS_TOKEN
devop-loss datasource test prometheus-prod

# Query PromQL (instant or range)
devop-loss query --datasource prometheus-prod --expr 'up' --output json
devop-loss query --datasource prometheus-prod --expr 'up' --start -15m --step 30s

# Register a direct exporter and scrape it
devop-loss exporter add --name node-exporter --type node-exporter \
  --url http://192.168.1.10:9100/metrics
devop-loss exporter test node-exporter

# Simplest: put Grafana JSON files in ./dashboard (or set dashboard.dir), then
# run one command; the dashboard view opens automatically
devop-loss

# Optional: import a dashboard explicitly, inspect compatibility, open it in the TUI
devop-loss dashboard import ./grafana-dashboard.json \
  --map-datasource grafana-prom=prometheus-prod --non-interactive
devop-loss dashboard inspect node-exporter-full
devop-loss dashboard open node-exporter-full

# Run one panel, or generate a reusable shell script (never contains secrets)
devop-loss dashboard panel node-exporter-full cpu-usage
devop-loss dashboard generate-cli node-exporter-full --output-file ./node-exporter.sh

# Export a stored dashboard (native or Grafana-compatible subset)
devop-loss dashboard export node-exporter-full --format grafana --output-file ./node-exporter.json
```

Dashboard access requires a connected datasource. `devop-loss connect` runs a live health check **before** saving anything: on failure it exits with code 1 and leaves the configuration untouched. On success it saves the datasource as default, resolves dashboard references to it and writes `connections.json` next to the config file. Every `dashboard show`/`panel` re-checks the required datasources live, and the TUI checks them every 15 s: if a datasource is unreachable (or no datasource is configured), the dashboard CLI commands fail with an explanatory error and the Dashboard view shows a locked screen with the `connect` command instead of stale data. `connections.json` is informational (used by `datasource list` and the TUI); it never grants access on its own.

Dashboard folder configuration (loaded by `devop-loss` with no command):

```yaml
dashboard:
  dir: ./dashboard            # or ./dashboards, default ~/.config/devop-loss/dashboards
  auto_open: true             # open the dashboard view when JSON files are loaded
  datasource: prometheus-prod # fallback for Grafana datasource references
  datasource_mappings:
    grafana-prom: prometheus-prod
```

Raw Grafana JSON exports and native devop-loss dashboard JSON files are both
read from the folder. Relative `dir` paths use the current directory; the
`DEVOP_LOSS_DASHBOARDS_DIR` environment variable overrides the folder. If no
file is present, the interface stays on the basic Overview screen.

Notes:

- `--output-file` is used by `dashboard export` and `dashboard generate-cli` because the global `--output table|json` option selects the output format.
- `datasource add` and `exporter add` work non-interactively with flags or interactively when the required values are omitted. Secrets use `--token-env`, `--password-env` or `--username-env`; values are redacted from logs, errors, JSON output and generated scripts.
- Datasources and exporters can also be configured in `config.yaml` (see `examples/config.yaml`). TLS verification is enabled by default; custom CA certificates are configured explicitly.
- The TUI dashboard view (`6`) renders panels from the Grafana JSON grid: stat tiles (thresholds, value mappings, text mode), gauge/bargauge bars, timeseries charts with axes, series legend and threshold lines, pie charts, histograms, tables and text panels. Keys: `←→↑↓` or `hjkl` to move between panels, `Enter` for panel details, `t` to change the time range, `v` to change dashboard variables, `d` to switch datasource, `[`/`]` to switch dashboards and `r` to refresh. Query errors and loading states are shown per panel; the view stays locked until the required datasource is connected.
- Grafana JSON translation reads PromQL targets (instant/range, per-target datasource, interval/step, legendFormat, hidden targets) and panel settings: units, decimals, min/max, thresholds (absolute/percentage), value mappings and ranges/regex, field overrides (`byName`/`byRegexp`) for unit, decimals, min/max, color, mappings, thresholds and display name, legend/display/text options, reduce options, repeat, dashboard variables (`$__interval`, `$__rate_interval`, `$__interval_ms`, `$__range*`, `$__from`/`$__to`, `${var:format}` and `[[var]]`, plus `label_values`/`query_result` query variables fetched when no default exists), and real transformations (`renameByRegex`, `renameByPrefix`, `organize`, `filterByValue`, `sortBy`, `filterFieldsByName`, `reduce`, `seriesToRows`, `limit`). `merge` and `labelsToFields` are accepted as documented no-ops. Support is a documented subset, not full Grafana compatibility: `stat`, `gauge`, `timeseries`, `barchart`, `table`, `text`, `piechart` and `histogram` are supported; `bargauge`, legacy `graph`, `radialbar`, `trend`, `candlestick`, `xychart`, `heatmap`, `logs`, `state-timeline` and `status-history` are partial; `nodeGraph`, `sankey`, `geomap` and `canvas` are reported as unsupported and shown as value lists. `dashboard inspect` prints the full matrix. See [docs/operations/observability.md](docs/operations/observability.md).

## Configuration

Default path: `~/.config/devop-loss/config.yaml` (created with `devop-loss config init`). If the default file does not exist, built-in defaults are used and the system collector is enabled. A missing file passed explicitly with `--config` or `DEVOP_LOSS_CONFIG` is an error.

```yaml
app:
  refresh_interval: 2s
  theme: dark
  unicode: true
  timezone: local

metrics:
  enabled: true
  mode: live
  retention: 7d

collectors:
  system:
    enabled: true
  docker:
    enabled: true
    socket: /var/run/docker.sock   # unix path, unix://, npipe://, //./pipe/..., tcp://host:port, http://host:port
    timeout: 5s                    # 500ms .. 60s
  kubernetes:
    enabled: false
  prometheus:
    enabled: false
    scrape_interval: 15s
    endpoints: []

logs:
  enabled: true
  max_buffer_size: 10000

alerts:
  enabled: true
  evaluation_interval: 15s
```

A full annotated example is in [`examples/config.yaml`](examples/config.yaml). Unknown fields are rejected during validation to catch typos.

Validation rules include refresh interval `250ms..60s`, retention `1m..365d`, log buffer `1..1000000`, alerts evaluation interval `>= 1s`, Docker socket format and timeout `500ms..60s`, Prometheus scrape interval `>= 1s`, and endpoint URLs starting with `http://` or `https://`.

The Docker collector is enabled by default and connects to `/var/run/docker.sock`. When the default path is configured, `DOCKER_HOST` is honored and on Windows the default becomes the Docker Desktop named pipe `//./pipe/docker_engine`. If Docker is not running or the socket is not mounted, the rest of the app still starts and Docker is reported as `UNAVAILABLE` with a clear message.

Enabling an integration that is not implemented in this build (Kubernetes, Prometheus) or setting `metrics.mode` to `history`/`external` does **not** crash the app: it produces a validation warning and, when applicable, a collector shown as `UNAVAILABLE`.

### Environment overrides

| Variable | Effect |
| --- | --- |
| `DEVOP_LOSS_CONFIG` | Configuration file path (same as `--config`) |
| `DEVOP_LOSS_REFRESH_INTERVAL` | `app.refresh_interval` (e.g. `5s`) |
| `DEVOP_LOSS_THEME` | `dark` or `light` |
| `DEVOP_LOSS_TIMEZONE` | `local` or `utc` |
| `DEVOP_LOSS_UNICODE` | `true` / `false` (ASCII fallback) |
| `DEVOP_LOSS_METRICS_ENABLED` | `metrics.enabled` |
| `DEVOP_LOSS_METRICS_MODE` | `live`, `history` or `external` |
| `DEVOP_LOSS_METRICS_RETENTION` | `metrics.retention` |
| `DEVOP_LOSS_SYSTEM_ENABLED` | `collectors.system.enabled` |
| `DEVOP_LOSS_DOCKER_ENABLED` | `collectors.docker.enabled` |
| `DEVOP_LOSS_DOCKER_SOCKET` | `collectors.docker.socket` (e.g. `tcp://127.0.0.1:2375`) |
| `DEVOP_LOSS_DOCKER_TIMEOUT` | `collectors.docker.timeout` (e.g. `3s`) |
| `DOCKER_HOST` | Used when `collectors.docker.socket` is the default `/var/run/docker.sock` |
| `DEVOP_LOSS_KUBERNETES_ENABLED` | `collectors.kubernetes.enabled` |
| `DEVOP_LOSS_PROMETHEUS_ENABLED` | `collectors.prometheus.enabled` |
| `DEVOP_LOSS_LOGS_ENABLED` | `logs.enabled` |
| `DEVOP_LOSS_ALERTS_ENABLED` | `alerts.enabled` |
| `DEVOP_LOSS_LOG_LEVEL` | Tracing filter (default `warn`) |
| `DEVOP_LOSS_DASHBOARDS_DIR` | Directory of imported dashboards (default `~/.config/devop-loss/dashboards`) |
| `PROMETHEUS_TOKEN` (example) | Secret referenced by `auth.token_env` / `--token-env` in datasource or exporter configuration |

Secret-looking configuration keys (password, token, secret, credential, API key, authorization, etc.) are always replaced with `[REDACTED]` by `config show` and are redacted in error text. `config init` sets file permissions to `0600` on Unix.

## Platform support and differences

| Capability | Linux | macOS | Windows |
| --- | --- | --- | --- |
| CPU global/per-core, RAM, swap | yes | yes | yes |
| Filesystems capacity | yes | yes | yes |
| Disk I/O counters | OS/sysinfo dependent | OS/sysinfo dependent | OS/sysinfo dependent |
| Network interfaces and throughput | yes | yes | yes |
| Load average | yes | yes | **unavailable** (metric omitted, shown clearly) |
| Per-process thread count | yes | where tasks are exposed | where tasks are exposed |
| Process user name | yes | yes | where available |

Metrics that the OS does not expose are omitted or shown as unavailable; devop-loss does not invent values.

## Docker deployment

```bash
docker build -t devop-loss:dev .
docker run --rm devop-loss:dev version
docker run --rm devop-loss:dev system
```

The runtime image:

- is multi-stage and based on `debian:bookworm-slim`
- runs as a non-root user (`devop-loss`, UID 10001)
- exposes config at `/home/devop-loss/.config/devop-loss/config.yaml` and data at `/var/lib/devop-loss`
- supports an interactive TTY with `docker run --rm -it`

The included `docker-compose.yml` wires the host Docker socket for Docker monitoring and adds a test Prometheus + node-exporter stack wired to a mounted config (`docker/devop-loss/config.yaml`):

```yaml
services:
  prometheus:
    image: prom/prometheus:v2.55.1
    ports: ["9090:9090"]
    volumes:
      - ./docker/prometheus/prometheus.yml:/etc/prometheus/prometheus.yml:ro
  node-exporter:
    image: prom/node-exporter:v1.8.2
    ports: ["9100:9100"]
  devop-loss:
    image: ercdockercr/devop-loss:latest
    stdin_open: true
    tty: true
    depends_on: [prometheus, node-exporter]
    volumes:
      - /var/run/docker.sock:/var/run/docker.sock:ro
      - ./docker/devop-loss/config.yaml:/home/devop-loss/.config/devop-loss/config.yaml:ro
      - ./examples/dashboards:/home/devop-loss/dashboards:ro
```

### Start the Compose stack

```bash
docker compose pull
docker compose up -d
docker compose ps
```

The image entrypoint detects the Docker socket group at container start on Linux hosts and on Docker Desktop, adds the `devop-loss` user to that group, then drops root privileges. No `.env` or `DOCKER_GID` variable is needed. The stack starts `prometheus` (`http://127.0.0.1:9090`), `node-exporter` (`http://127.0.0.1:9100/metrics`) and `devop-loss`. The `devop-loss` service has `stdin_open: true` and `tty: true`, so the TUI process stays alive in the background and you can `exec` commands in it. Wait about 10 s for the first Prometheus scrape.

The test datasource is `prometheus` (`http://prometheus:9090`, default) and the test exporter is `node-exporter` (`http://node-exporter:9100/metrics`). The mounted dashboard `examples/dashboards/node-exporter.json` (`node-exporter-terminal`) shows the supported panel variants: stat, gauge, bargauge, timeseries, piechart, histogram, barchart, table and text.

### Exec, TUI or run?

```bash
# CLI command in the running container. `exec` does not use the entrypoint,
# so the command starts with `devop-loss`.
docker compose exec devop-loss devop-loss config validate
docker compose exec devop-loss devop-loss datasource test prometheus
docker compose exec devop-loss devop-loss system
docker compose exec devop-loss devop-loss dashboard show node-exporter-terminal

# Interactive TUI in a new one-shot container (dashboard opens automatically)
docker compose run --rm devop-loss

# Or attach to the TUI already running from `docker compose up -d`
docker compose attach devop-loss
```

Use `docker compose exec devop-loss devop-loss` only against a running container that has a TTY; prefer `docker compose run --rm devop-loss` for a clean interactive session. Stop the stack with `docker compose down` (add `-v` to remove Prometheus data). Full command list: [docs/operations/observability.md](docs/operations/observability.md#test-with-docker-compose). For a manual run:

```bash
docker run --rm -it \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  devop-loss:dev
```

### Container data versus host data

In Docker, the built-in system collector reads the namespaces of the **devop-loss container**, not the host. On the image default, `devop-loss system` reports the container hostname (the container ID), the image OS (Debian bookworm), the container processes and network interfaces, and an `overlay` root filesystem plus bind mounts (`/etc/hosts`, `/etc/hostname`, `/etc/resolv.conf`). CPU count, memory total, uptime and load average can still show host-wide values because `/proc` is not fully isolated by default. A `[container]` tag and a `Scope: container` line appear in the TUI Overview/System panels and in the `system` table output; `host.in_container` is `true` in JSON.

To get host-level data you have two options:

- **Mount host paths and share namespaces** (Linux hosts, deliberate security choice): `--pid=host --network=host --uts=host -v /:/hostfs:ro -v /etc/os-release:/etc/os-release:ro`. `hostname`, processes, network interfaces and filesystems then come from the host. Compose comments show where to uncomment `pid: host` and `network_mode: host`.
- **Use Prometheus/node-exporter** (preferred for production): the Compose stack already provides `http://prometheus:9090`; run `devop-loss connect --url http://prometheus:9090 --name prometheus` inside the container. Values are then host-accurate as far as node-exporter can see the host.

On Windows/macOS with Docker Desktop, even host namespace flags show the Linux VM, not the Windows or macOS host. See [docs/operations/docker.md](docs/operations/docker.md) for the tested results and limitations.

## Security considerations

- No root requirement for local monitoring; the application runs with user privileges.
- Collector failures are isolated and reported; they never terminate the application.
- Buffers and history series counts are bounded to prevent unbounded memory growth.
- TLS verification is never disabled by default.
- Secrets are redacted from configuration output and error messages.
- Dashboard logs are written to the platform data directory (`devop-loss/devop-loss.log`), not stderr, so terminal rendering is not corrupted.
- The Docker collector is enabled by default and uses the host socket configured in `collectors.docker.socket` (`/var/run/docker.sock`). Socket access can grant host-level control: mount it read-only (`:ro`); the image entrypoint adds the socket group to the non-root user and drops privileges. Disable the collector with `collectors.docker.enabled=false` or `DEVOP_LOSS_DOCKER_ENABLED=false` if you do not want Docker monitoring. devop-loss only issues read-only HTTP GET requests; note that a read-only bind mount does not make the Docker API itself read-only.
- Kubernetes integration remains disabled by default and must be enabled explicitly.
- No destructive actions (process termination, Docker mutations, Kubernetes mutations) exist in this build.

See [SECURITY.md](SECURITY.md) for reporting vulnerabilities.

## Troubleshooting

- **Dashboard says it requires a TTY**: run it in an interactive terminal. Use `devop-loss system --output table` or `--output json` for scripts and CI.
- **Terminal too small**: the TUI needs at least `60x16`. Resize the window or enlarge the terminal font.
- **`Load` shows "unavailable on this platform"**: load average is not supported on Windows; this is expected.
- **Docker shows `UNAVAILABLE` or `permission denied`**: start Docker and mount `/var/run/docker.sock` in the container. The image entrypoint adds the socket group automatically; if you override the entrypoint or run with `--user`, pass `--group-add` with the host socket group. Check `devop-loss doctor` and `devop-loss docker`. Set `collectors.docker.socket` or `DOCKER_HOST` for remote/TCP endpoints.
- **A collector shows `UNAVAILABLE`**: its integration is enabled in configuration but not available in this build. Check `devop-loss collectors list` and `devop-loss doctor`.
- **Windows link error `link.exe` / missing MSVC build tools**: install Visual Studio Build Tools with the "Desktop development with C++" workload, or use the Docker build.
- **Configuration errors**: run `devop-loss config validate` to see all validation messages.

## Development

See [docs/development/getting-started.md](docs/development/getting-started.md) for prerequisites, commands, project layout and how to add a collector.

```bash
make fmt-check
make lint
make test
make release
make docker-build
```

CI runs formatting, Clippy (`-D warnings`), tests and a release build on Linux, Windows and macOS, plus a Docker build and a RustSec dependency audit.

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) first.

## License

MIT — see [LICENSE](LICENSE).

Third-party names such as Grafana, Prometheus, Docker, Kubernetes and OpenTelemetry are trademarks of their respective owners. This project is independent and is not endorsed by or affiliated with those projects. `aksakalli/gtop` is referenced as UX inspiration only; no source code was copied.
