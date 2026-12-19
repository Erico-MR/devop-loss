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

## Limitations

- Grafana support covers the documented subset above. It does not claim full
  Grafana compatibility for alert rules, annotations, library panels, plugin
  panels or advanced transformations.
- Only Prometheus-compatible datasources are implemented. The datasource
  abstraction leaves room for future backends (InfluxDB, Loki, Elasticsearch,
  PostgreSQL).
- Query results depend on the Prometheus server and its available metrics.
