//! Converts parsed Grafana dashboards into native `devop-loss` dashboards.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::error::redact_text;
use crate::dashboard::model::{
    CompatibilityLevel, CompatibilityReport, Dashboard, DashboardPanel, DashboardSource,
    DashboardTimeRange, DashboardVariable, GridPos, PanelCompatibility, PanelRef, PanelTarget,
    PanelTarget as NativeTarget, Threshold, is_supported_transformation, slugify, unique_id,
};
use crate::datasources::registry::DatasourceRegistry;
use crate::datasources::resolver::{DatasourceResolver, Resolution};
use crate::integrations::IntegrationError;
use crate::integrations::grafana::mapper::map_panel_type_detailed;
use crate::integrations::grafana::models::{
    GrafanaDatasourceRef, GrafanaPanel, GrafanaThresholds, GrafanaVariable,
};
use crate::integrations::grafana::parser::{
    ParsedGrafanaDashboard, grafana_panel_text, parse_dashboard_file, parse_dashboard_str,
    target_datasource,
};

#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Explicit Grafana UID/name -> registered datasource mappings.
    pub map_datasources: BTreeMap<String, String>,
    /// Datasource used when no explicit mapping applies.
    pub default_datasource: Option<String>,
    /// Override the stored dashboard name (slug).
    pub name: Option<String>,
}

impl ImportOptions {
    /// Parses `source=target` mappings from CLI arguments.
    pub fn parse_mapping(raw: &str) -> Result<(String, String), IntegrationError> {
        let (source, target) = raw.split_once('=').ok_or_else(|| {
            IntegrationError::config(format!(
                "invalid datasource mapping `{raw}` (expected <grafana-uid-or-name>=<datasource>)"
            ))
        })?;
        let source = source.trim();
        let target = target.trim();
        if source.is_empty() || target.is_empty() {
            return Err(IntegrationError::config(format!(
                "invalid datasource mapping `{raw}` (both sides must not be empty)"
            )));
        }
        Ok((source.to_string(), target.to_string()))
    }
}

/// Summary produced by `dashboard import`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportReport {
    pub name: String,
    pub title: String,
    pub panels: usize,
    pub imported_panels: Vec<PanelRef>,
    pub partial_panels: Vec<PanelRef>,
    pub unsupported_panels: Vec<PanelRef>,
    pub unsupported_visualizations: Vec<String>,
    pub unsupported_transformations: Vec<String>,
    pub missing_datasources: Vec<String>,
    pub invalid_queries: Vec<PanelRef>,
    pub unresolved_references: Vec<String>,
    pub variables: Vec<String>,
    pub datasource_refs: Vec<String>,
    pub datasource_mappings: BTreeMap<String, String>,
}

impl ImportReport {
    pub fn from_dashboard(
        dashboard: &Dashboard,
        datasource_refs: Vec<String>,
        datasource_mappings: BTreeMap<String, String>,
    ) -> Self {
        let compatibility = CompatibilityReport::from_dashboard(dashboard);
        Self {
            name: dashboard.name.clone(),
            title: dashboard.title.clone(),
            panels: compatibility.total_panels,
            imported_panels: compatibility.imported,
            partial_panels: compatibility.partial,
            unsupported_panels: compatibility.unsupported,
            unsupported_visualizations: compatibility.unsupported_visualizations,
            unsupported_transformations: compatibility.unsupported_transformations,
            missing_datasources: compatibility.missing_datasources,
            invalid_queries: compatibility.invalid_queries,
            unresolved_references: compatibility.unresolved_references,
            variables: dashboard.variables.iter().map(|v| v.name.clone()).collect(),
            datasource_refs,
            datasource_mappings,
        }
    }
}

fn variable_references(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut refs = Vec::new();
    let mut index = 0usize;
    while index < chars.len() {
        if chars[index] == '$' {
            let mut end = index + 1;
            if end < chars.len() && chars[end] == '{' {
                end += 1;
                let start = end;
                while end < chars.len() && chars[end] != '}' {
                    end += 1;
                }
                if end < chars.len() {
                    let token: String = chars[start..end].iter().collect();
                    let name = token.split(':').next().unwrap_or("").to_string();
                    if !name.is_empty() {
                        refs.push(name);
                    }
                    index = end + 1;
                    continue;
                }
            } else {
                while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                {
                    end += 1;
                }
                if end > index + 1 {
                    refs.push(chars[index + 1..end].iter().collect());
                    index = end;
                    continue;
                }
            }
        } else if chars[index] == '['
            && index + 1 < chars.len()
            && chars[index + 1] == '['
            && let Some(close_rel) = chars[index + 2..]
                .windows(2)
                .position(|pair| pair == [']', ']'])
        {
            let name: String = chars[index + 2..index + 2 + close_rel].iter().collect();
            refs.push(name.trim().to_string());
            index = index + 2 + close_rel + 2;
            continue;
        }
        index += 1;
    }
    refs.sort();
    refs.dedup();
    refs
}

fn thresholds_from_panel(panel: &GrafanaPanel) -> Vec<Threshold> {
    let collect = |thresholds: &GrafanaThresholds| -> Vec<Threshold> {
        thresholds
            .steps
            .iter()
            .map(|step| Threshold {
                color: step.color.clone(),
                value: step.value,
            })
            .collect()
    };
    if let Some(thresholds) = &panel.field_config.defaults.thresholds
        && !thresholds.steps.is_empty()
    {
        return collect(thresholds);
    }
    if let Some(value) = panel.options.get("thresholds")
        && let Ok(thresholds) = serde_json::from_value::<GrafanaThresholds>(value.clone())
        && !thresholds.steps.is_empty()
    {
        return collect(&thresholds);
    }
    Vec::new()
}

fn describe_value_mapping(value: &Value) -> String {
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "value" => {
            if let Some(options) = value.get("options").and_then(Value::as_object) {
                let pairs: Vec<String> = options
                    .iter()
                    .take(6)
                    .map(|(key, mapped)| {
                        let text = mapped
                            .get("text")
                            .and_then(Value::as_str)
                            .or_else(|| mapped.as_str())
                            .unwrap_or("");
                        format!("{key}={text}")
                    })
                    .collect();
                return format!("value: {}", pairs.join(", "));
            }
        }
        "range" => {
            if let Some(options) = value.get("options").and_then(Value::as_object) {
                let from = options
                    .get("from")
                    .map(Value::to_string)
                    .unwrap_or_default();
                let to = options.get("to").map(Value::to_string).unwrap_or_default();
                let text = options
                    .get("result")
                    .and_then(|result| result.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                return format!("range {from}..{to} -> {text}");
            }
        }
        "regex" => return "regex mapping".to_string(),
        _ => {}
    }
    let raw = serde_json::to_string(value).unwrap_or_default();
    format!("mapping {}", raw.chars().take(60).collect::<String>())
}

fn convert_variables(
    parsed: &ParsedGrafanaDashboard,
    resolver: &DatasourceResolver<'_>,
) -> Vec<DashboardVariable> {
    let names: BTreeSet<String> = parsed
        .variables
        .iter()
        .filter(|variable| !variable.name.trim().is_empty())
        .map(|variable| variable.name.clone())
        .collect();
    let mut out = Vec::new();
    for variable in parsed
        .variables
        .iter()
        .filter(|variable| !variable.name.trim().is_empty())
    {
        let query = variable.query_text();
        let kind = variable.var_type.trim().to_ascii_lowercase();
        let mut options = variable.option_values();
        if options.is_empty() && matches!(kind.as_str(), "custom" | "interval") {
            options = query
                .split(',')
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
                .collect();
        }
        if options.is_empty() && !matches!(kind.as_str(), "query" | "datasource" | "adhoc") {
            options = variable.current_values();
        }
        options.dedup();
        let depends_on: Vec<String> = variable_references(&query)
            .into_iter()
            .filter(|reference| reference != &variable.name && names.contains(reference))
            .collect();
        let datasource_resolution = resolver.resolve(variable.datasource.as_ref());
        let (datasource, datasource_ref) = match variable.datasource.as_ref() {
            Some(reference) if !reference.is_empty() => (
                datasource_resolution.name().map(str::to_string),
                Some(reference.label()),
            ),
            _ => (datasource_resolution.name().map(str::to_string), None),
        };
        out.push(DashboardVariable {
            name: variable.name.clone(),
            label: variable
                .label
                .clone()
                .filter(|label| !label.trim().is_empty()),
            kind: if kind.is_empty() {
                "custom".to_string()
            } else {
                kind
            },
            query,
            current: variable.current_values(),
            options,
            multi: variable.multi,
            include_all: variable.include_all,
            datasource,
            datasource_ref,
            depends_on,
        });
    }
    out
}

fn base_datasource_ref(panel: &GrafanaPanel) -> Option<GrafanaDatasourceRef> {
    if let Some(reference) = panel.datasource.as_ref().filter(|r| !r.is_empty()) {
        return Some(reference.clone());
    }
    panel
        .targets
        .iter()
        .filter(|target| !target.hide)
        .find_map(|target| target.datasource.clone().filter(|r| !r.is_empty()))
}

fn convert_panel(
    panel: &GrafanaPanel,
    index: usize,
    resolver: &DatasourceResolver<'_>,
    used_ids: &mut BTreeSet<String>,
) -> Result<DashboardPanel, IntegrationError> {
    let panel_type = panel.panel_type.trim().to_string();
    let mapping = map_panel_type_detailed(&panel_type);
    let mut notes = mapping.notes;
    let mut level = mapping.level;

    let raw_title = panel
        .title
        .clone()
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| format!("Panel {}", panel.id.unwrap_or((index + 1) as i64)));
    let id = unique_id(&slugify(&raw_title), used_ids);

    let base_ref = base_datasource_ref(panel);
    let resolution = resolver.resolve(base_ref.as_ref());
    let datasource = resolution.name().map(str::to_string);
    let datasource_ref = base_ref.as_ref().map(|reference| reference.label());

    // Report target-level datasource differences.
    let target_refs: BTreeSet<String> = panel
        .targets
        .iter()
        .filter(|target| !target.hide)
        .filter_map(|target| {
            target_datasource(panel, target.datasource.as_ref()).map(|r| r.label())
        })
        .collect();
    if target_refs.len() > 1 {
        notes.push(format!(
            "targets reference {} different datasources; the first resolved one is used",
            target_refs.len()
        ));
        if level == CompatibilityLevel::Supported {
            level = CompatibilityLevel::Partial;
        }
    }

    let mut targets = Vec::new();
    for (target_index, target) in panel.targets.iter().enumerate() {
        let expr = target.expr.clone().unwrap_or_default();
        let legend = target
            .legend_format
            .clone()
            .filter(|legend| !legend.trim().is_empty());
        targets.push(NativeTarget {
            ref_id: if target.ref_id.trim().is_empty() {
                ((b'A' + target_index as u8) as char).to_string()
            } else {
                target.ref_id.clone()
            },
            expr,
            legend,
            instant: target.instant || target.range == Some(false),
            unit: None,
            hidden: target.hide,
        });
    }

    let legends: Vec<String> = targets
        .iter()
        .filter_map(|target| target.legend.clone())
        .collect();

    let unit = panel
        .field_config
        .defaults
        .unit
        .clone()
        .filter(|unit| !unit.trim().is_empty());
    let decimals = panel.field_config.defaults.decimals;
    let thresholds = thresholds_from_panel(panel);
    let value_mappings: Vec<String> = panel
        .field_config
        .defaults
        .mappings
        .iter()
        .map(describe_value_mapping)
        .collect();

    let mut transformations = Vec::new();
    let mut unsupported = Vec::new();
    for transformation in &panel.transformations {
        let id_value = transformation.id.trim();
        if id_value.is_empty() {
            continue;
        }
        transformations.push(id_value.to_string());
        if !is_supported_transformation(id_value) {
            unsupported.push(format!("unsupported transformation `{id_value}`"));
            notes.push(format!("transformation `{id_value}` is not applied"));
            if level == CompatibilityLevel::Supported {
                level = CompatibilityLevel::Partial;
            }
        }
    }
    if !panel.field_config.overrides.is_empty() {
        notes.push(format!(
            "{} field override(s) are kept as metadata only",
            panel.field_config.overrides.len()
        ));
        if level == CompatibilityLevel::Supported {
            level = CompatibilityLevel::Partial;
        }
    }
    if let Some(repeat) = panel.repeat.as_deref().filter(|r| !r.trim().is_empty()) {
        notes.push(format!(
            "repeating panel using variable `${repeat}`; shown once in the terminal"
        ));
        if level == CompatibilityLevel::Supported {
            level = CompatibilityLevel::Partial;
        }
    }

    let text = if mapping.kind == crate::dashboard::model::PanelKind::Text {
        grafana_panel_text(panel).or_else(|| panel.description.clone())
    } else {
        None
    };

    let requires_configuration =
        mapping.kind.needs_query() && datasource.is_none() && !panel.targets.is_empty();
    if requires_configuration {
        notes.push(format!(
            "datasource `{}` is not resolved; map it with --map-datasource",
            datasource_ref.as_deref().unwrap_or("unknown")
        ));
    }

    let grid = panel
        .grid_pos
        .as_ref()
        .map(|grid| GridPos {
            x: grid.x,
            y: grid.y,
            w: grid.w,
            h: grid.h,
        })
        .unwrap_or_default()
        .sanitized();

    let mut panel_notes = notes;
    if let Resolution::Unresolved { reason, .. } = &resolution
        && mapping.kind.needs_query()
        && !panel_notes.iter().any(|note| note.contains(reason))
    {
        panel_notes.push(format!("datasource unresolved: {reason}"));
    }
    if datasource_ref.is_none() && requires_configuration {
        panel_notes.push("panel has no datasource reference".to_string());
    }

    Ok(DashboardPanel {
        id,
        title: redact_text(&raw_title),
        description: panel
            .description
            .clone()
            .filter(|description| !description.trim().is_empty()),
        kind: mapping.kind,
        compatibility: PanelCompatibility {
            level,
            grafana_type: if panel_type.is_empty() {
                "unknown".to_string()
            } else {
                panel_type
            },
            notes: panel_notes,
        },
        grid,
        unit,
        decimals,
        datasource,
        datasource_ref,
        targets,
        thresholds,
        legends,
        value_mappings,
        transformations,
        unsupported,
        repeat: panel
            .repeat
            .clone()
            .filter(|repeat| !repeat.trim().is_empty()),
        text,
        requires_configuration,
    })
}

/// Imports a Grafana dashboard JSON string into the native dashboard model.
pub fn import_grafana_text(
    text: &str,
    registry: &DatasourceRegistry,
    options: &ImportOptions,
) -> Result<(Dashboard, ImportReport), IntegrationError> {
    let parsed = parse_dashboard_str(text)?;
    import_parsed(&parsed, registry, options)
}

/// Imports a Grafana dashboard JSON file.
pub fn import_grafana_file(
    path: &Path,
    registry: &DatasourceRegistry,
    options: &ImportOptions,
) -> Result<(Dashboard, ImportReport), IntegrationError> {
    let parsed = parse_dashboard_file(path)?;
    import_parsed(&parsed, registry, options)
}

fn import_parsed(
    parsed: &ParsedGrafanaDashboard,
    registry: &DatasourceRegistry,
    options: &ImportOptions,
) -> Result<(Dashboard, ImportReport), IntegrationError> {
    let resolver = DatasourceResolver::new(
        registry,
        &options.map_datasources,
        options.default_datasource.as_deref(),
    );
    let title = parsed.title();
    let name_source = options
        .name
        .clone()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| parsed.uid().unwrap_or_else(|| title.clone()));
    let name = slugify(&name_source);

    let variables = convert_variables(parsed, &resolver);
    let mut used_ids = BTreeSet::new();
    let mut panels = Vec::with_capacity(parsed.panels.len());
    for (index, panel) in parsed.panels.iter().enumerate() {
        panels.push(convert_panel(panel, index, &resolver, &mut used_ids)?);
    }

    let datasource_refs: Vec<String> = parsed
        .datasource_refs
        .iter()
        .map(|entry| entry.reference.label())
        .collect();

    let dashboard = Dashboard {
        name: name.clone(),
        title,
        description: parsed.description(),
        uid: parsed.uid(),
        source: DashboardSource::Grafana,
        imported_at: Utc::now(),
        time_range: DashboardTimeRange {
            from: parsed.time_from(),
            to: parsed.time_to(),
        },
        refresh: parsed.doc.refresh_string(),
        variables,
        panels,
        datasource_mappings: options.map_datasources.clone(),
        original: Some(parsed.raw.clone()),
    };
    let report =
        ImportReport::from_dashboard(&dashboard, datasource_refs, options.map_datasources.clone());
    Ok((dashboard, report))
}

/// List of datasource references that could not be resolved during import
/// (used to prompt for interactive mappings).
pub fn unresolved_datasource_refs(parsed: &ParsedGrafanaDashboard) -> Vec<GrafanaDatasourceRef> {
    parsed
        .datasource_refs
        .iter()
        .map(|entry| entry.reference.clone())
        .collect()
}

/// Extracts variable names referenced in a Grafana variable query.
pub fn variable_query_references(variable: &GrafanaVariable) -> Vec<String> {
    variable_references(&variable.query_text())
}

/// Alias used by tests to avoid unused import warnings for GrafanaPanel.
#[allow(dead_code)]
fn _panel_type(panel: &GrafanaPanel) -> &str {
    &panel.panel_type
}

/// Alias kept for panel target re-export compatibility.
#[allow(dead_code)]
type _PanelTargetAlias = PanelTarget;

/// Grafana fixture shared with the export and CLI-generation tests.
#[cfg(test)]
pub(crate) fn fixture() -> &'static str {
    tests::FIXTURE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datasources::config::DatasourceConfig;

    pub const FIXTURE: &str = r###"{
      "title": "Node Exporter Full",
      "uid": "node-full",
      "description": "Host metrics from node_exporter",
      "refresh": "30s",
      "time": {"from": "now-1h", "to": "now"},
      "templating": {"list": [
        {"name": "instance", "type": "query", "label": "Instance",
         "query": {"query": "label_values(node_load1, instance)"},
         "datasource": {"type": "prometheus", "uid": "grafana-prom"},
         "current": {"value": "host1"}, "includeAll": true, "multi": true},
        {"name": "threshold", "type": "constant", "query": "80", "current": {"value": "80"}},
        {"name": "env", "type": "custom", "query": "prod,staging", "current": {"value": "prod"}}
      ]},
      "panels": [
        {"id": 1, "type": "timeseries", "title": "CPU Usage",
         "description": "CPU busy percentage",
         "gridPos": {"x": 0, "y": 0, "w": 12, "h": 8},
         "datasource": {"type": "prometheus", "uid": "grafana-prom"},
         "targets": [
           {"refId": "A", "expr": "100 - avg(rate(node_cpu_seconds_total{instance=\"$instance\",mode=\"idle\"}[$__rate_interval])) * 100", "legendFormat": "{{cpu}}"},
           {"refId": "B", "expr": "avg(node_load1{instance=\"$instance\"})"}
         ],
         "fieldConfig": {"defaults": {"unit": "percent", "decimals": 1,
           "thresholds": {"mode": "absolute", "steps": [{"color": "green", "value": null}, {"color": "red", "value": 80}]},
           "mappings": [{"type": "value", "options": {"1": {"text": "up"}}}]}},
         "transformations": [{"id": "renameByRegex"}, {"id": "merge"}]},
        {"id": 2, "type": "stat", "title": "Memory Usage",
         "gridPos": {"x": 12, "y": 0, "w": 12, "h": 8},
         "datasource": {"type": "prometheus", "uid": "missing-ds"},
         "targets": [{"refId": "A", "expr": "100 - node_memory_MemAvailable_bytes / node_memory_MemTotal_bytes * 100", "datasource": {"type": "prometheus", "uid": "missing-ds"}}],
         "fieldConfig": {"defaults": {"unit": "percent"}}},
        {"id": 3, "type": "text", "title": "Notes", "gridPos": {"x": 0, "y": 8, "w": 24, "h": 4},
         "options": {"mode": "markdown", "content": "## Notes\nCPU and memory."}},
        {"id": 4, "type": "piechart", "title": "Disk Usage", "gridPos": {"x": 0, "y": 12, "w": 12, "h": 8},
         "datasource": {"type": "prometheus", "uid": "grafana-prom"},
         "targets": [{"refId": "A", "expr": "node_filesystem_avail_bytes"}]},
        {"id": 5, "type": "gauge", "title": "CPU Usage", "gridPos": {"x": 12, "y": 12, "w": 12, "h": 8},
         "datasource": {"type": "prometheus", "uid": "grafana-prom"}, "repeat": "instance",
         "targets": [{"refId": "A", "expr": "up"}]}
      ]
    }"###;

    fn registry() -> DatasourceRegistry {
        DatasourceRegistry::from_config(&[
            DatasourceConfig {
                name: "prometheus-prod".into(),
                url: "http://127.0.0.1:9090".into(),
                is_default: true,
                ..DatasourceConfig::default()
            },
            DatasourceConfig {
                name: "prometheus-staging".into(),
                url: "http://127.0.0.1:9091".into(),
                ..DatasourceConfig::default()
            },
        ])
    }

    fn options() -> ImportOptions {
        ImportOptions {
            map_datasources: BTreeMap::from([(
                "grafana-prom".to_string(),
                "prometheus-prod".to_string(),
            )]),
            default_datasource: None,
            name: None,
        }
    }

    #[test]
    fn imports_dashboard_and_maps_panels() {
        let (dashboard, report) = import_grafana_text(FIXTURE, &registry(), &options()).unwrap();
        assert_eq!(dashboard.name, "node-full");
        assert_eq!(dashboard.title, "Node Exporter Full");
        assert_eq!(dashboard.description, "Host metrics from node_exporter");
        assert_eq!(dashboard.time_range.from, "now-1h");
        assert_eq!(dashboard.refresh.as_deref(), Some("30s"));
        assert_eq!(dashboard.source, DashboardSource::Grafana);
        assert!(dashboard.original.is_some());

        // Unique slugs for duplicate titles.
        let ids: Vec<&str> = dashboard.panels.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            vec![
                "cpu-usage",
                "memory-usage",
                "notes",
                "disk-usage",
                "cpu-usage-2"
            ]
        );

        let cpu = dashboard.panel("cpu-usage").unwrap();
        assert_eq!(cpu.kind, crate::dashboard::model::PanelKind::TimeSeries);
        assert_eq!(cpu.datasource.as_deref(), Some("prometheus-prod"));
        assert_eq!(cpu.unit.as_deref(), Some("percent"));
        assert_eq!(cpu.decimals, Some(1));
        assert_eq!(cpu.targets.len(), 2);
        assert_eq!(cpu.targets[0].legend.as_deref(), Some("{{cpu}}"));
        assert_eq!(cpu.thresholds.len(), 2);
        assert_eq!(cpu.value_mappings.len(), 1);
        assert!(cpu.transformations.contains(&"merge".to_string()));
        assert!(cpu.unsupported.iter().any(|u| u.contains("renameByRegex")));
        assert_eq!(cpu.compatibility.level, CompatibilityLevel::Partial);

        let memory = dashboard.panel("memory-usage").unwrap();
        assert!(memory.requires_configuration);
        assert!(memory.datasource.is_none());
        assert_eq!(memory.datasource_ref.as_deref(), Some("missing-ds"));

        let notes = dashboard.panel("notes").unwrap();
        assert_eq!(notes.kind, crate::dashboard::model::PanelKind::Text);
        assert!(notes.text.as_deref().unwrap().contains("## Notes"));

        let pie = dashboard.panel("disk-usage").unwrap();
        assert_eq!(pie.kind, crate::dashboard::model::PanelKind::Unsupported);
        assert_eq!(pie.compatibility.level, CompatibilityLevel::Unsupported);

        let repeated = dashboard.panel("cpu-usage-2").unwrap();
        assert_eq!(repeated.repeat.as_deref(), Some("instance"));
        assert_eq!(repeated.compatibility.level, CompatibilityLevel::Partial);

        // Variables, dependencies and options.
        assert_eq!(dashboard.variables.len(), 3);
        let instance = dashboard.variable("instance").unwrap();
        assert_eq!(instance.datasource.as_deref(), Some("prometheus-prod"));
        assert_eq!(instance.current, vec!["host1"]);
        assert!(instance.include_all);
        assert!(instance.multi);
        let env = dashboard.variable("env").unwrap();
        assert_eq!(env.options, vec!["prod", "staging"]);
        assert_eq!(env.current, vec!["prod"]);

        // Report.
        assert_eq!(report.panels, 5);
        assert_eq!(report.imported_panels.len(), 2); // notes text panel + memory (needs config)
        assert!(!report.partial_panels.is_empty());
        assert_eq!(report.unsupported_panels.len(), 1);
        assert_eq!(report.unsupported_visualizations, vec!["piechart"]);
        assert_eq!(report.unsupported_transformations, vec!["renameByRegex"]);
        assert!(
            report
                .missing_datasources
                .contains(&"missing-ds".to_string())
        );
        assert!(report.imported_panels.iter().any(|p| p.id == "notes"));
    }

    #[test]
    fn maps_datasource_by_default_datasource_and_explicit_name() {
        let registry = registry();
        let opts = ImportOptions {
            map_datasources: BTreeMap::new(),
            default_datasource: Some("prometheus-staging".into()),
            name: Some("Custom Name".into()),
        };
        let (dashboard, _) = import_grafana_text(FIXTURE, &registry, &opts).unwrap();
        assert_eq!(dashboard.name, "custom-name");
        let cpu = dashboard.panel("cpu-usage").unwrap();
        assert_eq!(cpu.datasource.as_deref(), Some("prometheus-staging"));

        // No mapping and no default override: UID references stay unresolved.
        let opts = ImportOptions::default();
        let (dashboard, report) = import_grafana_text(FIXTURE, &registry, &opts).unwrap();
        let cpu = dashboard.panel("cpu-usage").unwrap();
        assert!(cpu.datasource.is_none());
        assert!(cpu.requires_configuration);
        assert!(report.datasource_refs.contains(&"grafana-prom".to_string()));
        let parsed = ImportOptions::parse_mapping("uid=prometheus-prod").unwrap();
        assert_eq!(parsed, ("uid".to_string(), "prometheus-prod".to_string()));
        assert!(ImportOptions::parse_mapping("bad").is_err());
        assert!(ImportOptions::parse_mapping("=x").is_err());
    }

    #[test]
    fn variable_dependencies_are_detected() {
        let yaml = r#"{
          "title": "Deps",
          "panels": [],
          "templating": {"list": [
            {"name": "job", "type": "query", "query": "label_values(up, job)"},
            {"name": "instance", "type": "query", "query": "label_values(up{job=\"$job\"}, instance)"},
            {"name": "other", "type": "query", "query": "label_values(up{job=\"${job}\", instance=[[instance]]}, x)"}
          ]}
        }"#;
        let (dashboard, _) = import_grafana_text(
            yaml,
            &DatasourceRegistry::default(),
            &ImportOptions::default(),
        )
        .unwrap();
        assert!(dashboard.variable("job").unwrap().depends_on.is_empty());
        assert_eq!(
            dashboard.variable("instance").unwrap().depends_on,
            vec!["job"]
        );
        assert_eq!(
            dashboard.variable("other").unwrap().depends_on,
            vec!["instance", "job"]
        );
        assert_eq!(
            variable_query_references(&dashboard_variable_raw()),
            Vec::<String>::new()
        );
    }

    fn dashboard_variable_raw() -> GrafanaVariable {
        GrafanaVariable::default()
    }

    #[test]
    fn unresolved_datasources_are_listed_in_report() {
        let yaml = r#"{"title":"No DS","panels":[
          {"id":1,"type":"stat","title":"Up","datasource":{"type":"prometheus","uid":"unknown-uid"},
           "targets":[{"refId":"A","expr":"up"}]}
        ]}"#;
        let registry = DatasourceRegistry::from_config(&[
            DatasourceConfig {
                name: "prod".into(),
                url: "http://a:9090".into(),
                ..DatasourceConfig::default()
            },
            DatasourceConfig {
                name: "staging".into(),
                url: "http://b:9090".into(),
                ..DatasourceConfig::default()
            },
        ]);
        let (dashboard, report) =
            import_grafana_text(yaml, &registry, &ImportOptions::default()).unwrap();
        let up = dashboard.panel("up").unwrap();
        assert!(up.requires_configuration);
        assert!(up.datasource.is_none());
        assert_eq!(report.missing_datasources, vec!["unknown-uid"]);
        assert!(
            report
                .unresolved_references
                .iter()
                .any(|r| r.contains("unknown-uid"))
        );
        let parsed = parse_dashboard_str(yaml).unwrap();
        assert_eq!(unresolved_datasource_refs(&parsed).len(), 1);
    }
}
