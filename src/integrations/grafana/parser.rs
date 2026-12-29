//! Grafana dashboard JSON parsing and flattening. This module only builds
//! Grafana structures; conversion to the native model happens in `importer.rs`.

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::integrations::IntegrationError;
use crate::integrations::grafana::models::{
    GrafanaDashboardDoc, GrafanaDatasourceRef, GrafanaGridPos, GrafanaPanel, GrafanaVariable,
};

/// One datasource reference found in a dashboard document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatasourceReference {
    pub reference: GrafanaDatasourceRef,
    pub source: String,
}

/// Result of parsing a Grafana JSON document.
#[derive(Debug, Clone)]
pub struct ParsedGrafanaDashboard {
    pub doc: GrafanaDashboardDoc,
    /// Raw Grafana dashboard object (without the API `dashboard` wrapper).
    pub raw: Value,
    /// Panels with `row` containers expanded.
    pub panels: Vec<GrafanaPanel>,
    pub variables: Vec<GrafanaVariable>,
    pub datasource_refs: Vec<DatasourceReference>,
}

impl ParsedGrafanaDashboard {
    pub fn title(&self) -> String {
        self.doc
            .title
            .clone()
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| "Untitled dashboard".to_string())
    }

    pub fn uid(&self) -> Option<String> {
        self.doc.uid.clone().filter(|uid| !uid.trim().is_empty())
    }

    pub fn description(&self) -> String {
        self.doc.description.clone().unwrap_or_default()
    }

    pub fn time_from(&self) -> String {
        self.doc
            .time
            .as_ref()
            .and_then(|time| time.from.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "now-1h".to_string())
    }

    pub fn time_to(&self) -> String {
        self.doc
            .time
            .as_ref()
            .and_then(|time| time.to.clone())
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| "now".to_string())
    }
}

fn flatten_panels(panels: &[GrafanaPanel], out: &mut Vec<GrafanaPanel>, depth: usize) {
    if depth > 6 {
        return;
    }
    for panel in panels {
        let is_row = panel.panel_type.eq_ignore_ascii_case("row");
        if is_row {
            if !panel.panels.is_empty() {
                flatten_panels(&panel.panels, out, depth + 1);
            }
            continue;
        }
        if panel.panel_type.trim().is_empty() && panel.panels.is_empty() && panel.title.is_none() {
            continue;
        }
        out.push(panel.clone());
        if !panel.panels.is_empty() {
            flatten_panels(&panel.panels, out, depth + 1);
        }
    }
}

fn push_ref(
    refs: &mut Vec<DatasourceReference>,
    seen: &mut BTreeSet<String>,
    reference: &GrafanaDatasourceRef,
    source: String,
) {
    if reference.is_empty() {
        return;
    }
    let key = format!(
        "{}|{}|{}",
        reference.uid.as_deref().unwrap_or(""),
        reference.name.as_deref().unwrap_or(""),
        reference.ds_type.as_deref().unwrap_or("")
    );
    if seen.insert(key) {
        refs.push(DatasourceReference {
            reference: reference.clone(),
            source,
        });
    }
}

/// Extracts the datasource reference effective for a target.
pub fn target_datasource(
    panel: &GrafanaPanel,
    target_datasource: Option<&GrafanaDatasourceRef>,
) -> Option<GrafanaDatasourceRef> {
    if let Some(reference) = target_datasource
        && !reference.is_empty()
    {
        return Some(reference.clone());
    }
    panel
        .datasource
        .clone()
        .filter(|reference| !reference.is_empty())
}

fn panel_text(panel: &GrafanaPanel) -> Option<String> {
    panel
        .options
        .get("content")
        .and_then(Value::as_str)
        .or_else(|| panel.options.get("text").and_then(Value::as_str))
        .map(str::to_string)
}

/// Parses a Grafana dashboard JSON string. Accepts either a bare dashboard
/// object or the Grafana API export envelope `{"dashboard": {...}, "meta": ...}`.
pub fn parse_dashboard_str(text: &str) -> Result<ParsedGrafanaDashboard, IntegrationError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|err| IntegrationError::parse(format!("invalid JSON: {err}")))?;
    let raw = match &value {
        Value::Object(map) => match map.get("dashboard") {
            Some(Value::Object(inner)) => Value::Object(inner.clone()),
            _ => value.clone(),
        },
        _ => {
            return Err(IntegrationError::parse(
                "Grafana dashboard JSON must be an object",
            ));
        }
    };
    if !raw.is_object() {
        return Err(IntegrationError::parse(
            "Grafana dashboard JSON must be an object",
        ));
    }
    if raw.get("panels").is_none() && raw.get("rows").is_none() && raw.get("title").is_none() {
        return Err(IntegrationError::parse(
            "JSON does not look like a Grafana dashboard (missing `title` and `panels`)",
        ));
    }
    let doc: GrafanaDashboardDoc = serde_json::from_value(raw.clone())
        .map_err(|err| IntegrationError::parse(format!("invalid Grafana dashboard: {err}")))?;

    let mut panels = Vec::new();
    flatten_panels(&doc.panels, &mut panels, 0);
    // Legacy dashboards store panels in `rows` and only give them a `span`.
    // Give those panels a synthetic grid position so the terminal layout works.
    let mut row_y = panels
        .iter()
        .filter_map(|panel| panel.grid_pos.as_ref())
        .map(|grid| grid.y.saturating_add(grid.h))
        .max()
        .unwrap_or(0);
    for row in &doc.rows {
        let mut x = 0u32;
        let mut row_height = 0u32;
        for raw_panel in &row.panels {
            let mut panel = raw_panel.clone();
            if panel.grid_pos.is_none() {
                let width = panel.span.unwrap_or(12).clamp(1, 12) * 2;
                let height = legacy_height(&panel).unwrap_or(8);
                if x > 0 && x + width > 24 {
                    row_y += row_height;
                    x = 0;
                    row_height = 0;
                }
                panel.grid_pos = Some(GrafanaGridPos {
                    x,
                    y: row_y,
                    w: width,
                    h: height,
                });
                x += width;
                row_height = row_height.max(height);
            }
            flatten_panels(std::slice::from_ref(&panel), &mut panels, 0);
        }
        if row_height > 0 {
            row_y += row_height;
        } else if x > 0 {
            row_y += 8;
        }
    }
    let variables = doc
        .templating
        .as_ref()
        .map(|templating| templating.list.clone())
        .unwrap_or_default();

    let mut refs = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, panel) in panels.iter().enumerate() {
        let title = panel
            .title
            .clone()
            .unwrap_or_else(|| format!("panel {}", index + 1));
        if let Some(reference) = &panel.datasource {
            push_ref(&mut refs, &mut seen, reference, format!("panel `{title}`"));
        }
        for target in &panel.targets {
            if let Some(reference) = &target.datasource {
                push_ref(
                    &mut refs,
                    &mut seen,
                    reference,
                    format!("panel `{title}` target {}", target.ref_id),
                );
            }
        }
    }
    for variable in &variables {
        if let Some(reference) = &variable.datasource {
            push_ref(
                &mut refs,
                &mut seen,
                reference,
                format!("variable `${}`", variable.name),
            );
        }
    }

    Ok(ParsedGrafanaDashboard {
        doc,
        raw,
        panels,
        variables,
        datasource_refs: refs,
    })
}

/// Height in grid rows from legacy `height` values such as `200px`, `200` or `8`.
fn legacy_height(panel: &GrafanaPanel) -> Option<u32> {
    let raw = match panel.height.as_ref()? {
        serde_json::Value::Number(number) => number.as_f64()?,
        serde_json::Value::String(text) => text
            .trim()
            .trim_end_matches("px")
            .trim()
            .parse::<f64>()
            .ok()?,
        _ => return None,
    };
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    Some(((raw / 25.0).round() as u32).clamp(4, 24))
}

pub fn parse_dashboard_file(path: &Path) -> Result<ParsedGrafanaDashboard, IntegrationError> {
    let text = fs::read_to_string(path).map_err(|err| {
        IntegrationError::config(format!("cannot read {}: {err}", path.display()))
    })?;
    parse_dashboard_str(&text)
}

/// Panel text content (markdown or plain) when present.
pub fn grafana_panel_text(panel: &GrafanaPanel) -> Option<String> {
    panel_text(panel)
}

/// Raw timeline value helper exposed for tests.
pub fn raw_panel_count(parsed: &ParsedGrafanaDashboard) -> usize {
    parsed.panels.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DASHBOARD: &str = r##"{
      "title": "Node Exporter",
      "uid": "node-exporter",
      "description": "Host metrics",
      "version": 3,
      "refresh": "30s",
      "time": {"from": "now-6h", "to": "now"},
      "templating": {"list": [
        {"name": "instance", "type": "query", "query": "label_values(up, instance)", "datasource": {"type": "prometheus", "uid": "gingraf"}}
      ]},
      "panels": [
        {"id": 10, "type": "row", "title": "CPU", "collapsed": false, "panels": [
          {"id": 1, "type": "timeseries", "title": "CPU Usage", "gridPos": {"x": 0, "y": 1, "w": 12, "h": 8},
           "datasource": {"type": "prometheus", "uid": "gingraf"},
           "targets": [{"refId": "A", "expr": "100 - avg(rate(node_cpu_seconds_total{mode=\"idle\"}[5m])) * 100", "legendFormat": "{{cpu}}"}],
           "fieldConfig": {"defaults": {"unit": "percent", "thresholds": {"mode": "absolute", "steps": [{"color": "green", "value": null}, {"color": "red", "value": 80}]}}}},
          {"id": 2, "type": "stat", "title": "Memory Usage", "gridPos": {"x": 12, "y": 1, "w": 12, "h": 8},
           "datasource": "Prometheus legacy",
           "targets": [{"refId": "A", "expr": "100 - node_memory_MemAvailable_bytes / node_memory_MemTotal_bytes * 100", "datasource": {"type": "prometheus", "uid": "other"}}]}
        ]},
        {"id": 20, "type": "text", "title": "Notes", "gridPos": {"x": 0, "y": 10, "w": 24, "h": 4}, "options": {"mode": "markdown", "content": "# Hello\nSome text"}},
        {"id": 21, "type": "piechart", "title": "Disk Pie", "gridPos": {"x": 0, "y": 14, "w": 12, "h": 8}, "targets": [{"refId": "A", "expr": "node_filesystem_size_bytes"}]},
        {"id": 22, "type": "timeseries", "title": "CPU Usage", "gridPos": {"x": 12, "y": 14, "w": 12, "h": 8}, "repeat": "instance", "transformations": [{"id": "reduce"}, {"id": "merge"}]}
      ]
    }"##;

    #[test]
    fn parses_and_flattens_panels() {
        let parsed = parse_dashboard_str(DASHBOARD).unwrap();
        assert_eq!(parsed.title(), "Node Exporter");
        assert_eq!(parsed.uid().as_deref(), Some("node-exporter"));
        assert_eq!(parsed.description(), "Host metrics");
        assert_eq!(parsed.time_from(), "now-6h");
        assert_eq!(parsed.panels.len(), 5);
        let titles: Vec<String> = parsed
            .panels
            .iter()
            .map(|p| p.title.clone().unwrap_or_default())
            .collect();
        assert_eq!(
            titles,
            vec![
                "CPU Usage",
                "Memory Usage",
                "Notes",
                "Disk Pie",
                "CPU Usage"
            ]
        );
    }

    #[test]
    fn extracts_variables_datasource_refs_and_order() {
        let parsed = parse_dashboard_str(DASHBOARD).unwrap();
        assert_eq!(parsed.panels.len(), 5);
        assert_eq!(parsed.variables.len(), 1);
        assert_eq!(parsed.variables[0].name, "instance");
        let labels: Vec<String> = parsed
            .datasource_refs
            .iter()
            .map(|r| r.reference.label())
            .collect();
        assert!(labels.contains(&"gingraf".to_string()));
        assert!(labels.contains(&"Prometheus legacy".to_string()));
        assert!(labels.contains(&"other".to_string()));
        let target_ref = &parsed.panels[1].targets[0].datasource;
        let effective = target_datasource(&parsed.panels[1], target_ref.as_ref()).unwrap();
        assert_eq!(effective.label(), "other");
        let effective_panel = target_datasource(&parsed.panels[0], None).unwrap();
        assert_eq!(effective_panel.label(), "gingraf");
    }

    #[test]
    fn accepts_api_export_envelope() {
        let wrapped = serde_json::json!({"meta": {"type": "db"}, "dashboard": serde_json::from_str::<Value>(DASHBOARD).unwrap()});
        let parsed = parse_dashboard_str(&wrapped.to_string()).unwrap();
        assert_eq!(parsed.title(), "Node Exporter");
        assert!(parsed.raw.get("dashboard").is_none());
    }

    #[test]
    fn rejects_invalid_documents() {
        assert!(
            parse_dashboard_str("not json")
                .unwrap_err()
                .to_string()
                .contains("invalid JSON")
        );
        assert!(parse_dashboard_str("[]").is_err());
        assert!(
            parse_dashboard_str("{\"foo\": 1}")
                .unwrap_err()
                .to_string()
                .contains("does not look like")
        );
    }

    #[test]
    fn parses_legacy_rows_layout_with_span_and_height() {
        let legacy = r##"{
          "title": "Legacy",
          "schemaVersion": 13,
          "rows": [
            {"title": "Overview", "panels": [
              {"id": 1, "type": "singlestat", "title": "Uptime", "span": 4, "height": "200px",
               "datasource": "Prometheus", "targets": [{"refId": "A", "expr": "up"}]},
              {"id": 2, "type": "graph", "title": "CPU", "span": 8,
               "datasource": "Prometheus", "targets": [{"refId": "A", "expr": "rate(node_cpu_seconds_total[5m])"}]}
            ]},
            {"title": "Second row", "panels": [
              {"id": 3, "type": "table-old", "title": "Table", "span": 12,
               "targets": [{"refId": "A", "expr": "node_load1"}]}
            ]}
          ]
        }"##;
        let parsed = parse_dashboard_str(legacy).unwrap();
        assert_eq!(parsed.panels.len(), 3);
        let uptime = &parsed.panels[0];
        let grid = uptime.grid_pos.as_ref().unwrap();
        assert_eq!((grid.x, grid.y, grid.w, grid.h), (0, 0, 8, 8));
        let cpu = &parsed.panels[1];
        let grid = cpu.grid_pos.as_ref().unwrap();
        assert_eq!((grid.x, grid.y, grid.w), (8, 0, 16));
        let table = &parsed.panels[2];
        let grid = table.grid_pos.as_ref().unwrap();
        assert_eq!((grid.x, grid.y, grid.w), (0, 8, 24));
        assert_eq!(
            parsed.datasource_refs.len(),
            1,
            "legacy string datasource refs are collected and deduplicated"
        );
    }

    #[test]
    fn extracts_text_panel_content() {
        let parsed = parse_dashboard_str(DASHBOARD).unwrap();
        let text_panel = parsed
            .panels
            .iter()
            .find(|p| p.panel_type == "text")
            .unwrap();
        assert_eq!(
            grafana_panel_text(text_panel).as_deref(),
            Some("# Hello\nSome text")
        );
        assert_eq!(raw_panel_count(&parsed), 5);
    }
}
