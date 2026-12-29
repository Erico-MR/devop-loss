# Observability operations: Prometheus, exporters and Grafana dashboards

This guide covers the Prometheus ecosystem integration in devop-loss: datasources,
queries, exporter scraping, Grafana dashboard import/export and the TUI dashboard view.

## Datasources

A datasource is a Prometheus-compatible HTTP API endpoint. Configure it with
`devop-loss datasource add` or in `config.yaml`:

```yaml
datasources:
  - name: prometheus-prod
    type: prometheus
    url: https://prometheus.example.com
    is_default: true
    access: proxy
    timeout: 15s
    connect_timeout: 5s
    auth:
      type: bearer
      token_env: PROMETHEUS_TOKEN
```

Supported options:

- `http` and `https` URLs with custom ports and base paths.
- `timeout` and `connect_timeout`.
- Auth: `none`, `basic` (`username`/`username_env`, `password`/`password_env`) or
  `bearer` (`token`/`token_env`).
- Custom HTTP headers and TLS settings (verification enabled by default,
  optional custom CA certificate path).
- `is_default` selects the datasource used when `--datasource` is omitted.
- `managed_by_datasource` on exporters avoids duplicate collection.

Secrets should be referenced through environment variables (`token_env`,
`password_env`, `username_env`). They are never printed by `datasource inspect`,
`datasource list`, query output, error messages or generated scripts.

Commands:

```bash
# Recommended: connect a Prometheus in one step (live-tested before saving)
devop-loss connect --url http://127.0.0.1:9090 --name prometheus-prod
devop-loss datasource list [--output json]
devop-loss datasource add --name prod --url https://prometheus.example.com \
  --auth-type bearer --token-env PROMETHEUS_TOKEN
devop-loss datasource inspect prod
devop-loss datasource test prod
devop-loss datasource set-default prod
devop-loss datasource remove prod
```

Without flags, `datasource add` prompts for missing values in an interactive
terminal.

### Connect a datasource and unlock dashboards

`devop-loss connect --url URL [--name NAME] [--default]` (alias
`devop-loss datasource connect`) wires devop-loss to a Prometheus server:

1. It runs a live health check against the URL first (`/api/v1/status/buildinfo`).
   If the server is unreachable or rejects the request, the command exits with
   code 1 and the configuration is **not** modified.
2. On success it adds or updates the datasource, marks it as default, sets
   `dashboard.datasource`, rewrites broken Grafana mappings to this datasource,
   and records the successful check in `connections.json` next to the config
   file (`~/.config/devop-loss/connections.json` by default).
3. It reports whether dashboards are unlocked (`dashboards_unlocked: true` in
   `--output json`).

Dashboards only run against a verified connection:

- `dashboard show` and `dashboard panel` re-test the required datasources live
  at each invocation. If a datasource is unreachable, missing, or no datasource
  is configured, the command fails with a clear error instead of returning
  stale data.
- The TUI dashboard view checks connectivity at startup and every 15 s. While a
  required datasource is not connected, it shows a locked screen with the
  `devop-loss connect --url ...` command instead of panel results.
- `connections.json` is informational (shown by `datasource list` as
  `connected` and used by the TUI); it never grants access by itself.
- `datasource test NAME` updates the stored state on success or failure.

## Use your own Prometheus (npm or Docker)

devop-loss does not start, replace or scrape with its own Prometheus server. It
reads the Prometheus HTTP API (`/api/v1/...`). Any Prometheus 2.x/3.x server
reachable over HTTP or HTTPS works, on the same machine or on a remote host.

First check that the Prometheus API is reachable from where devop-loss runs:

```bash
curl http://127.0.0.1:9090/-/healthy
# or: curl https://prometheus.example.com/-/healthy
```

### With npm (binary on the host)

```bash
npm install -g devop-loss
devop-loss connect --url http://127.0.0.1:9090 --name prometheus
```

`connect` tests the server before saving anything. On success it stores the
datasource as default in `~/.config/devop-loss/config.yaml`, sets
`dashboard.datasource`, rewrites broken Grafana mappings and unlocks dashboards.
With dashboard files in the dashboard folder, `devop-loss` then opens the
dashboard view directly (`dashboard.auto_open` defaults to `true`).

If your Prometheus needs authentication, keep the secret in an environment
variable and register the datasource explicitly:

```bash
export PROMETHEUS_TOKEN=your-secret-token
devop-loss datasource add --name prometheus --url https://prometheus.example.com \
  --auth-type bearer --token-env PROMETHEUS_TOKEN --default
devop-loss datasource test prometheus
devop-loss query --expr 'up'
```

Use `http://` or `https://` URLs with optional port and base path. Basic auth,
custom headers, custom CA and timeouts are described in
[Datasources](#datasources).

### With Docker

The container must be able to reach your Prometheus URL:

- **Prometheus on the Docker host (Linux):** add
  `--add-host=host.docker.internal:host-gateway` (or use `--network=host`) and
  use `http://host.docker.internal:9090`.
- **Docker Desktop (Windows/macOS):** `http://host.docker.internal:9090` works
  without extra flags. Containers run in a Linux VM, so a Prometheus running on
  Windows/macOS itself must listen on an address reachable from that VM.
- **Prometheus in the same Compose project:** use its service name, for example
  `http://prometheus:9090`.
- **Prometheus on another machine:** use its LAN address or public URL.

Create a config file (for example `./devop-loss-config.yaml`):

```yaml
datasources:
  - name: prometheus
    type: prometheus
    url: http://host.docker.internal:9090
    enabled: true
    is_default: true

dashboard:
  dir: /home/devop-loss/dashboards
  datasource: prometheus
  auto_open: true
```

Mount it read-only and start the terminal:

```bash
docker run --rm -it \
  --add-host=host.docker.internal:host-gateway \
  -v "$PWD/devop-loss-config.yaml:/home/devop-loss/.config/devop-loss/config.yaml:ro" \
  -v "$PWD/dashboard:/home/devop-loss/dashboards:ro" \
  -v /var/run/docker.sock:/var/run/docker.sock:ro \
  ercdockercr/devop-loss:latest
```

Remove the Docker socket line if you do not need Docker monitoring. On Linux,
`--add-host` is required for `host.docker.internal`; Docker Desktop provides it
already.

To let the container test and save the connection itself, mount a writable
config directory:

```bash
mkdir -p ./devop-loss-config
chown -R 10001:10001 ./devop-loss-config   # Linux: the container runs as UID 10001
docker run --rm -it --add-host=host.docker.internal:host-gateway \
  -v "$PWD/devop-loss-config:/home/devop-loss/.config/devop-loss" \
  ercdockercr/devop-loss:latest connect --url http://host.docker.internal:9090 --name prometheus
```

The included `docker-compose.yml` is the ready-made example for a Prometheus
service in Compose (`http://prometheus:9090`). Its config is mounted read-only,
so edit `docker/devop-loss/config.yaml` instead of running `connect` inside that
stack.

## Use your own node_exporter

[Prometheus Node Exporter](https://github.com/prometheus/node_exporter) exposes
host metrics on `http://<host>:9100/metrics`. Install it on each machine to
monitor, then let your Prometheus scrape it (recommended) or let devop-loss read
`/metrics` directly.

### 1. Run node_exporter on the host (Linux)

With Docker:

```bash
docker run -d --name node-exporter --restart unless-stopped \
  --net=host --pid=host \
  -v "/:/host:ro,rslave" \
  prom/node-exporter:v1.8.2 --path.rootfs=/host
curl -s http://127.0.0.1:9100/metrics | head
```

Alternatively install the native `node_exporter` binary/package and run it
under systemd. The default port is `9100`. On Kubernetes, the node-exporter
DaemonSet from the community chart already exposes the same metrics.

### 2. Scrape it with your Prometheus

Add a job to your `prometheus.yml` and reload Prometheus:

```yaml
scrape_configs:
  - job_name: node-exporter
    static_configs:
      - targets: ["192.168.1.10:9100"]
```

Pick the target address for where **Prometheus** runs:

- on the same host as node_exporter: `localhost:9100`;
- in Docker on Linux: the host gateway, for example `172.17.0.1:9100` (or run
  node_exporter in the same Compose network and use `node-exporter:9100`);
- in Docker Desktop: `host.docker.internal:9100`;
- Prometheus in the same Compose project as node_exporter: `node-exporter:9100`.

Reload with `curl -X POST http://127.0.0.1:9090/-/reload` when Prometheus runs
with `--web.enable-lifecycle`, or restart Prometheus. Then check from
devop-loss:

```bash
devop-loss query --expr 'up{job="node-exporter"}'
devop-loss query --expr 'node_load1'
```

Connect devop-loss to that Prometheus (see above). Values are now host-level as
far as node_exporter sees the host.

### 3. Read node_exporter without Prometheus (direct mode)

You can read the exposition text directly when you do not have Prometheus:

```bash
devop-loss exporter add --name node-exporter --type node-exporter \
  --url http://192.168.1.10:9100/metrics
devop-loss exporter test node-exporter
devop-loss exporter scrape node-exporter --limit 20
```

Direct exporter mode is useful for discovery and checks. Dashboard panels and
`devop-loss query` run PromQL against a Prometheus datasource, so install
Prometheus (or use an existing one) for dashboards.

### 4. Add a Grafana dashboard

Grafana dashboards are JSON files (not YAML). Public ones can be downloaded from
grafana.com. For example, the popular Node Exporter Full dashboard (ID 1860)
only needs node_exporter:

```bash
mkdir -p ~/.config/devop-loss/dashboards
curl -fsSL https://grafana.com/api/dashboards/1860/revisions/latest/download \
  -o ~/.config/devop-loss/dashboards/node-exporter-full.json
devop-loss dashboard inspect node-exporter-full
devop-loss
```

`dashboard inspect` shows supported, partial and unsupported panels before you
open the dashboard. The panels use the default Prometheus datasource written by
`devop-loss connect`. In Docker, mount the JSON folder at
`/home/devop-loss/dashboards` and set `dashboard.dir` to that path (the Compose
stack does this).

## Prometheus HTTP API client

`src/integrations/prometheus/` implements a reusable client for:

- `/api/v1/query` and `/api/v1/query_range`
- `/api/v1/labels` and `/api/v1/label/{name}/values`
- `/api/v1/series`
- `/api/v1/metadata`
- `/api/v1/targets` and `/api/v1/rules`
- `/api/v1/status/buildinfo` (health check)

Results are normalized into `QueryResult`/`MetricSample` structures reusable by
the rest of the application. Errors are sanitized and credentials are redacted.

```bash
devop-loss query --datasource prometheus-prod --expr 'up'
devop-loss query --datasource prometheus-prod --expr 'rate(node_cpu_seconds_total[5m])' \
  --start -15m --step 30s --output json
```

## Exporters

Two operating modes are supported:

- **Mode A — Prometheus integration**: devop-loss reads metrics through the
  Prometheus HTTP API. An exporter that Prometheus already scrapes should not be
  scraped directly by devop-loss.
- **Mode B — Direct exporter integration**: devop-loss fetches the exporter
  `/metrics` endpoint and parses the Prometheus exposition format itself.

```yaml
exporters:
  - name: node-exporter-production
    type: prometheus-exporter
    url: http://192.168.1.10:9100/metrics
    enabled: true
    scrape_interval: 15s
    scrape_timeout: 5s
    # managed_by_datasource: prometheus-prod
```

Built-in adapters: node-exporter, cAdvisor, blackbox, PostgreSQL, MySQL, Redis,
NGINX, HAProxy, Docker, Kubernetes and custom Prometheus-compatible exporters.

```bash
devop-loss exporter list
devop-loss exporter add --name node --type node-exporter \
  --url http://192.168.1.10:9100/metrics --scrape-interval 15s
devop-loss exporter inspect node
devop-loss exporter test node
devop-loss exporter scrape node --output json
devop-loss exporter remove node
```

When an exporter is registered with `managed_by_datasource`, direct scraping is
refused with an explanatory error unless `--direct` is passed. Scrape errors,
warnings, last successful scrape time and target health are tracked.

## Grafana dashboard import

```bash
devop-loss dashboard import ./grafana-dashboard.json \
  --map-datasource grafana-uid=prometheus-prod --non-interactive
```

Import steps:

1. Parse the Grafana dashboard JSON, including row panels and nested panels.
2. Extract panel titles, descriptions, grid positions, types, datasources,
   PromQL targets, refIds, legends, units, thresholds, field configs, value
   mappings, basic transformations, repeat settings, template variables and
   variable dependencies, time range and refresh interval.
3. Map each visualization to a native `PanelKind` and compatibility level.
4. Resolve datasource references (name, UID, type, default flag):
   - explicit `--map-datasource GRAFANA=DATASOURCE` wins;
   - registered datasource name or UID matches resolve automatically;
   - `--datasource NAME` selects a default for unresolved references;
   - in an interactive terminal, devop-loss asks for missing mappings;
   - unresolved references keep the panel importable and mark it as requiring
     configuration.
5. Store the dashboard in the configured dashboard folder (see below; default
   `~/.config/devop-loss/dashboards`) and print a compatibility report listing
   imported, partial and unsupported panels, unsupported transformations, missing
   datasources, invalid queries and unresolved references.

Original Grafana metadata is preserved in the stored dashboard for round-trip
export.

## Dashboard folder: one command, no import

To show dashboards with a single `devop-loss` command, put Grafana dashboard
JSON files (or native devop-loss dashboard files) in a folder and point the
configuration at it:

```yaml
dashboard:
  dir: ./dashboard            # folder with *.json dashboard files
  auto_open: true             # open the dashboard view when files are loaded
  datasource: prometheus-prod # fallback for Grafana datasource references
  datasource_mappings:        # optional explicit Grafana UID/name -> datasource
    grafana-prom: prometheus-prod
```

Then run `devop-loss` (or `docker compose run --rm devop-loss` in the Compose
stack). At startup devop-loss reads every `*.json` file in the folder:

- a raw Grafana export is converted on the fly (same parser and datasource
  resolution as `dashboard import`);
- a native devop-loss dashboard JSON file is loaded as-is;
- invalid files are skipped and reported as warnings.

When `dashboard.dir` is not set, `./dashboard` or `./dashboards` is used if the
folder exists, then `~/.config/devop-loss/dashboards`. The
`DEVOP_LOSS_DASHBOARDS_DIR` environment variable overrides the folder. If no
file is loaded, the application stays on the basic Overview screen. If no
datasource can be resolved, panels show a clear configuration error; the rest
of the interface still works.

All `dashboard` subcommands (`list`, `show`, `inspect`, `panel`, `open`,
`export`, `generate-cli`) read the same folder, so the import step is optional.
`dashboard import` writes the converted dashboard into that folder.

### Compatibility matrix

| Grafana | devop-loss | Status |
| --- | --- | --- |
| stat | stat | supported |
| gauge | gauge | supported |
| bargauge | gauge | partial (single bar) |
| timeseries | time_series | supported |
| trend, candlestick | time_series | partial |
| graph (legacy) | time_series | partial |
| barchart | bar_chart | supported |
| histogram | histogram | supported (aggregated buckets) |
| xychart | bar_chart | partial |
| piechart | pie_chart | supported |
| singlestat (legacy) | stat | partial (single value tile) |
| table-old (legacy) | table | partial |
| radialbar | gauge | partial |
| table | table | supported |
| heatmap | heatmap | partial |
| logs | logs | partial |
| text | text | supported |
| state-timeline | state_timeline | supported |
| status-history | state_timeline | partial |
| nodeGraph, sankey, geomap, canvas | value list | unsupported (reported, never silently dropped) |

Legacy dashboards that store panels in top-level `rows` (schema < 14, for
example older Docker or Prometheus overview dashboards) are converted too:
panel `span` and `height` values produce a grid layout. Grafana template
variables used as datasource UID (for example `${ds_prometheus}`) bind to the
default Prometheus datasource. Panel types such as `singlestat` and `table-old`
are mapped to their closest terminal equivalent and reported as partial.

Panel parameters read from Grafana JSON:

- PromQL targets: multiple targets per panel, per-target datasource, instant or
  range queries, explicit `range`, `interval`/`step`, `legendFormat` (Go-style
  `{{label}}` templates), hidden targets, dashboard variables in expressions.
- Variables: defaults/current, options, custom lists, `$__interval`
  (query step), `$__rate_interval` (`max(step + 15s, 60s)`, a scrape-interval
  approximation so `rate(...)` stays valid on short time ranges), `$__interval_ms`, `$__range`, `$__range_s`, `$__range_ms`,
  `$__from`, `$__to`, formats `${var:pipe|csv|regex|json|percentencode|singlequote|doublequote|raw}`
  and legacy `[[var]]`. Query variables (`label_values(label)`,
  `label_values(metric, label)`, `query_result(promql)`) are fetched from the
  datasource when the dashboard has no saved current value or options.
- Display: units (bytes, bits, percent, time, throughput, temperature, energy,
  length, mass, currency, data rates, custom prefixes and suffixes), decimals,
  min/max, thresholds (absolute and percentage) with colors, value mappings
  (value, range, regex), field overrides (`byName`, `byRegexp`) for display name,
  unit, decimals, min/max, color, thresholds and mappings, legend visibility and
  placement, text mode, reduce options calculations, orientation and line
  settings.
- Transformations: `renameByRegex`, `renameByPrefix`, `organize`,
  `filterByValue`, `sortBy`, `filterFieldsByName`, `reduce`, `seriesToRows` and
  `limit`. `merge` and `labelsToFields` are accepted as documented no-ops;
  other transformation ids are listed in `dashboard inspect`.

Remaining gaps: annotations, alert rules, library panels, plugin panels,
SQL/other datasource types, variable multi-value UI and nested row repeats are
not implemented.

`devop-loss dashboard inspect NAME` prints the current matrix and the report for
that dashboard.

## Dashboards, panels and CLI generation

```bash
devop-loss dashboard list
devop-loss dashboard inspect node-exporter-full
devop-loss dashboard show node-exporter-full
devop-loss dashboard panel node-exporter-full cpu-usage
devop-loss dashboard panel node-exporter-full cpu-usage --inspect
devop-loss dashboard generate-cli node-exporter-full --output-file ./node.sh
devop-loss dashboard generate-cli ./grafana-dashboard.json --exec
devop-loss dashboard export node-exporter-full --format grafana --output-file ./node.json
```

- Panel variables are substituted using dashboard variable defaults or CLI
  filters; time range and refresh settings are preserved.
- `generate-cli` emits `devop-loss query` commands for resolved panels and
  `devop-loss dashboard panel` commands for unresolved ones. Scripts start with
  `set -eu` and contain no resolved secrets.
- `dashboard export --format json` exports the native normalized model;
  `--format grafana` returns the preserved Grafana document when available, or a
  synthesized document for native dashboards. The synthesized output is a
  documented subset, not full Grafana compatibility.
- `dashboard export` and `dashboard generate-cli` use `--output-file PATH`
  (short `-o`) to write a file; the global `--output table|json` option selects
  the console output format.

## Interactive TUI dashboard

The dashboard view renders panels in the terminal from the Grafana JSON and the
resolved datasource, using the `gridPos` layout. It is locked (showing the
`connect` command) until the datasource required by the dashboard is connected:

- `stat` panels are colored tiles: big value centered on the threshold color
  (green / orange / red / blue) with value mappings, reduce calculation and text
  mode;
- `gauge` and `bargauge` panels draw horizontal bars with threshold colors and
  values;
- `timeseries` panels draw line charts with axes, series legend, fixed series
  colors and threshold lines;
- `piechart` and `histogram` panels draw reduced value bars;
- `table`, `text`, `logs`, `heatmap` and unsupported panels fall back to text.

Open a dashboard in the terminal:

```bash
devop-loss dashboard open node-exporter-full
```

Or press `6` in the main TUI. With dashboards in the dashboard folder and
`dashboard.auto_open: true`, `devop-loss` opens this view directly at startup.

| Key | Action |
| --- | --- |
| `←` `→` `↑` `↓` / `h` `j` `k` `l` | Move between panels |
| `Enter` | Open panel detail (PromQL, targets, errors, formatted result) |
| `Esc` | Close detail or leave the dashboard view |
| `t` | Change the time range preset |
| `v` | Change a dashboard variable |
| `d` | Switch datasource when mappings allow it |
| `[` / `]` | Previous / next dashboard |
| `r` | Refresh panels |

Panels show loading, success, skipped or error states. Query errors are shown on
the affected panel.

## Test with Docker Compose

The repository `docker-compose.yml` starts a complete test stack:

- `prometheus` (`prom/prometheus:v2.55.1`): API on <http://127.0.0.1:9090>,
  configured by `docker/prometheus/prometheus.yml` to scrape itself and
  `node-exporter` every 5 s.
- `node-exporter` (`prom/node-exporter:v1.8.2`): metrics on
  <http://127.0.0.1:9100/metrics>.
- `devop-loss`: uses the published image `ercdockercr/devop-loss:latest`, with
  `docker/devop-loss/config.yaml` mounted as its configuration. That config
  declares:
  - datasource `prometheus` (`http://prometheus:9090`, enabled, default);
  - exporter `node-exporter` (`http://node-exporter:9100/metrics`, direct mode);
  - dashboard folder `/home/devop-loss/dashboards` (`dashboard.dir`), with
    `dashboard.datasource: prometheus` and `auto_open: true`.
  The folder `examples/dashboards/` is mounted there (sample file
  `node-exporter.json`, dashboard name `node-exporter-terminal`). The sample
  dashboard shows the supported panel variants: 4 `stat` tiles (CPU, RAM, load,
  uptime), 2 `gauge` panels (CPU, RAM), 1 `bargauge` (partition usage), 1
  `piechart` (CPU by mode), 1 `histogram` (`prometheus_http_request_duration_seconds_bucket`),
  1 `barchart` (network receive by device), 1 `table` (filesystem usage), 3
  `timeseries` (CPU modes, memory, load) and a `text` notes panel.
  To test the managed mode, add `managed_by_datasource: prometheus` to the exporter
  entry (or register an exporter with `--managed-by-datasource prometheus`); then
  direct scraping is refused unless `--direct` is passed.

Start the stack:

```bash
docker compose up -d
docker compose ps
```

The `devop-loss` service has `stdin_open: true` and `tty: true`. The image
entrypoint drops privileges and starts the `devop-loss` binary; with no
arguments it runs the TUI, so after `up -d` the TUI process stays alive in the
background and `docker compose exec` works. Wait until `prometheus` is healthy
(about 5 s). Then run commands inside the `devop-loss` container. `exec` does not
apply the entrypoint, so start each command with `devop-loss`:

```bash
docker compose exec devop-loss devop-loss system
docker compose exec devop-loss devop-loss system --output json
```

Inside Docker, `system` reports the devop-loss **container** (hostname = container
ID, image OS, container processes/network, `overlay` root) and prints
`Scope : container`; JSON has `host.in_container: true`. Use the Compose
Prometheus/dashboards for host metrics, or mount host paths/namespaces
(`--pid=host --network=host --uts=host -v /:/hostfs:ro`, see
[docker operations](docker.md#what-the-container-can-and-cannot-see)).

```bash
# 1. Check the mounted configuration and datasource
docker compose exec devop-loss devop-loss config validate
docker compose exec devop-loss devop-loss datasource list
docker compose exec devop-loss devop-loss datasource test prometheus
# The mounted config already declares this datasource as default.
# For your own Prometheus, edit docker/devop-loss/config.yaml (the mount is read-only).

# 2. Run PromQL queries (wait ~10 s after start so Prometheus has samples)
docker compose exec devop-loss devop-loss query --expr 'up'
docker compose exec devop-loss devop-loss query --expr 'up' --start -5m --step 15s --output json
docker compose exec devop-loss devop-loss query --expr '100 - (avg(rate(node_cpu_seconds_total{mode="idle"}[1m])) * 100)'

# 3. Exporters
docker compose exec devop-loss devop-loss exporter list
docker compose exec devop-loss devop-loss exporter inspect node-exporter
docker compose exec devop-loss devop-loss exporter test node-exporter
docker compose exec devop-loss devop-loss exporter scrape node-exporter --limit 5

# 4. Dashboards: the folder is read directly, no import command needed
docker compose exec devop-loss devop-loss dashboard list
docker compose exec devop-loss devop-loss dashboard inspect node-exporter-terminal
docker compose exec devop-loss devop-loss dashboard show node-exporter-terminal
docker compose exec devop-loss devop-loss dashboard panel node-exporter-terminal cpu-utilise
docker compose exec devop-loss devop-loss dashboard panel node-exporter-terminal utilisation-des-partitions
docker compose exec devop-loss devop-loss dashboard generate-cli node-exporter-terminal --output-file node.sh

# Optional: import still works and saves into the same dashboard folder
docker compose exec devop-loss devop-loss dashboard import grafana-node-exporter.json \
  --map-datasource grafana-prom=prometheus --non-interactive

# 5. Interactive TUI dashboard: one command opens the dashboard view directly
docker compose run --rm devop-loss
```

You can also test from the host without the `devop-loss` container, using a
locally built binary (or `cargo run -- ...`) against
`http://127.0.0.1:9090`:

```bash
devop-loss datasource add --name local-prom --url http://127.0.0.1:9090 --default
devop-loss datasource test local-prom
devop-loss query --datasource local-prom --expr 'up'
devop-loss exporter add --name local-node --url http://127.0.0.1:9100/metrics
devop-loss exporter test local-node
# Read examples/dashboards directly through the configuration example
devop-loss --config examples/config.yaml dashboard show node-exporter-terminal
# Or use a local ./dashboard folder (auto-detected) and run the TUI
devop-loss dashboard show node-exporter-terminal
```

Notes:

- `docker compose exec devop-loss devop-loss <cmd>` runs a CLI command in the
  container already started by `up -d`. For the interactive TUI, use
  `docker compose run --rm devop-loss` (one-shot container, dashboard opens
  automatically) or `docker compose attach devop-loss` to attach to the running
  container's TUI. `docker compose run --rm devop-loss system` works too because
  `run` uses the entrypoint, so the binary name is not repeated.
- The scrape interval of the test Prometheus is 5 s. `up{job="node-exporter"}` and
  `node_*` metrics appear after the first scrape. Wait about 10 s after
  `docker compose up` before running dashboard panels that use `rate(...)`.
- `docker compose exec` runs the given command directly (the image entrypoint is
  not applied), so the command starts with `devop-loss` as shown above. In Git
  Bash on Windows, prefer relative output paths (for example `node.sh`) for
  `--output-file`, or set `MSYS_NO_PATHCONV=1` for `/tmp/...` paths.
- `node-exporter` in the container exposes the metrics of its own namespace; it
  is enough to test queries, exporters and dashboards, not host-accurate values.
- Stop and remove the stack with `docker compose down` (add `-v` to remove
  Prometheus data as well).

## Limitations

- Grafana support covers the documented subset above. It does not claim full
  Grafana compatibility for alert rules, annotations, library panels, plugin
  panels or advanced transformations.
- Only Prometheus-compatible datasources are implemented.
- Query results depend on the Prometheus server and its available metrics.
