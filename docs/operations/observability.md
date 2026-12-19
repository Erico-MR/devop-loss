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
5. Store the dashboard under `~/.config/devop-loss/dashboards` (override with
   `DEVOP_LOSS_DASHBOARDS_DIR`) and print a compatibility report listing imported,
   partial and unsupported panels, unsupported transformations, missing
   datasources, invalid queries and unresolved references.

Original Grafana metadata is preserved in the stored dashboard for round-trip
export.

### Compatibility matrix

| Grafana | devop-loss | Status |
| --- | --- | --- |
| stat | stat | supported |
| gauge | gauge | supported |
| bargauge | gauge | partial |
| timeseries | time_series | supported |
| graph | time_series | partial |
| barchart | bar_chart | supported |
| histogram | bar_chart | partial |
| table | table | supported |
| heatmap | heatmap | partial |
| logs | logs | partial |
| text | text | supported |
| state-timeline | state_timeline | supported |
| status-history | state_timeline | partial |
| piechart, radialbar, nodeGraph, sankey, geomap, canvas | value list | unsupported (reported, never silently dropped) |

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

Open a stored dashboard in the terminal:

```bash
devop-loss dashboard open node-exporter-full
```

Or press `6` in the main TUI.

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
- `devop-loss`: built from the local Dockerfile, with
  `docker/devop-loss/config.yaml` mounted as its configuration. That config
  declares:
  - datasource `prometheus` (`http://prometheus:9090`, enabled, default);
  - exporter `node-exporter` (`http://node-exporter:9100/metrics`, direct mode).
  The example dashboard is mounted at `/home/devop-loss/grafana-node-exporter.json`.
  To test the managed mode, add `managed_by_datasource: prometheus` to the exporter
  entry (or register an exporter with `--managed-by-datasource prometheus`); then
  direct scraping is refused unless `--direct` is passed.

Start the stack:

```bash
docker compose up -d --build
docker compose ps
```

Wait until `prometheus` is healthy (about 5 s). Then run commands inside the
`devop-loss` container:

```bash
# 1. Check the mounted configuration and datasource
docker compose exec devop-loss devop-loss config validate
docker compose exec devop-loss devop-loss datasource list
docker compose exec devop-loss devop-loss datasource test prometheus

# 2. Run PromQL queries (wait ~10 s after start so Prometheus has samples)
docker compose exec devop-loss devop-loss query --expr 'up'
docker compose exec devop-loss devop-loss query --expr 'up' --start -5m --step 15s --output json
docker compose exec devop-loss devop-loss query --expr '100 - (avg(rate(node_cpu_seconds_total{mode="idle"}[1m])) * 100)'

# 3. Exporters
docker compose exec devop-loss devop-loss exporter list
docker compose exec devop-loss devop-loss exporter inspect node-exporter
docker compose exec devop-loss devop-loss exporter test node-exporter
docker compose exec devop-loss devop-loss exporter scrape node-exporter --limit 5

# 4. Import the example Grafana dashboard and use it
docker compose exec devop-loss devop-loss dashboard import grafana-node-exporter.json \
  --map-datasource grafana-prom=prometheus --non-interactive
docker compose exec devop-loss devop-loss dashboard list
docker compose exec devop-loss devop-loss dashboard inspect node-exporter-full
docker compose exec devop-loss devop-loss dashboard show node-exporter-full
docker compose exec devop-loss devop-loss dashboard panel node-exporter-full cpu-usage
docker compose exec devop-loss devop-loss dashboard generate-cli node-exporter-full --output-file node.sh
docker compose exec devop-loss devop-loss dashboard export node-exporter-full --format grafana --output-file node.json

# 5. Interactive TUI dashboard (needs an interactive terminal)
docker compose exec devop-loss devop-loss dashboard open node-exporter-full
#   or start the main TUI with `docker compose run --rm devop-loss` and press 6
```

You can also test from the host without the `devop-loss` container, using a
locally built binary (or `cargo run -- ...`) against
`http://127.0.0.1:9090`:

```bash
devop-loss datasource add --name local-prom --url http://127.0.0.1:9090
devop-loss datasource test local-prom
devop-loss query --datasource local-prom --expr 'up'
devop-loss exporter add --name local-node --url http://127.0.0.1:9100/metrics
devop-loss exporter test local-node
devop-loss dashboard import examples/grafana-node-exporter.json \
  --map-datasource grafana-prom=local-prom --non-interactive
devop-loss dashboard panel node-exporter-full cpu-usage
```

Notes:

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
- Only Prometheus-compatible datasources are implemented. The datasource
  abstraction leaves room for future backends (InfluxDB, Loki, Elasticsearch,
  PostgreSQL).
- Query results depend on the Prometheus server and its available metrics.
